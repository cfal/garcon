import { afterAll, beforeAll, describe, expect, test } from 'bun:test';
import { appendFile, readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import type { AgentHandoffCommandRequest } from '../../../contract/chat-command-contracts.js';
import { isRecord } from '../../../contract/json.js';
import type { PreamblesMutationResponse, PreamblesSnapshot } from '../../../contract/preambles.js';
import type { AppliedPreambleReference } from '../../../contract/transcript-notice-details.js';
import { conversationalRows, relocatedClaudeProfile } from '../../support/claude-relocated-profile.js';
import {
  assistantContents,
  countUserContent,
  messagesOfType,
  userContents,
} from '../../support/chat-assertions.js';
import {
  claudeText,
  claudeToolUse,
} from '../../support/fake-claude-model.js';
import { type GarconTestClient } from '../../support/garcon-client.js';
import { forkAfterSourceSettles } from '../../support/fork-test-support.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import {
  LIVE_TURN_TIMEOUT_MS,
  reloadFromNativeHistory,
  reloadUntilNativeContains,
  reloadUntilNativeHasRows,
  waitForVisibleResponse,
} from '../../support/live-agent.js';
import {
  liveClaudeRunRequest,
  liveClaudeStartRequest,
} from '../../support/live-claude.js';
import { waitForPersistedChat, waitForPersistedNativeSession } from '../../support/persisted-chat.js';
import {
  startScriptedClaudeTestEnvironment,
  type ScriptedClaudeTestEnvironment,
} from '../../support/scripted-claude.js';
import { probeTranscriptLedger, transcriptLedgerPath } from '../../support/transcript-ledger-probe.js';

describe('scripted Claude persistence', () => {
  let environment: ScriptedClaudeTestEnvironment | undefined;

  beforeAll(async () => {
    environment = await startScriptedClaudeTestEnvironment();
  });

  afterAll(() => {
    environment?.dispose();
  });

  test('restores a tool turn from native history after restart', async () => {
    if (!environment) throw new Error('Scripted Claude environment was not initialized.');
    const testEnvironment = environment;
    const toolOutput = `SCRIPTED_CLAUDE_PERSIST_${crypto.randomUUID().replaceAll('-', '')}`;
    const reply = `SCRIPTED_CLAUDE_PERSIST_REPLY_${crypto.randomUUID().replaceAll('-', '')}`;
    const prompt = `Run the scripted persistence command for ${toolOutput}.`;
    const command = `printf %s ${toolOutput}`;
    testEnvironment.model.scriptTurn([
      claudeToolUse('toolu_scripted_persist', 'Bash', { command }),
    ]);
    testEnvironment.model.scriptTurn([claudeText(reply)]);

    await withIntegrationFixture('claude-scripted-persistence', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(liveClaudeStartRequest({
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
      const live = expectToolTurn(
        await fixture.client.getMessages(chatId),
        command,
        toolOutput,
        reply,
        prompt,
      );

      await fixture.restartGarcon();
      const restored = expectToolTurn(
        await fixture.client.getMessages(chatId),
        command,
        toolOutput,
        reply,
        prompt,
      );
      expect(restored).toEqual(live);
      testEnvironment.model.assertSettled();
    }, {
      serverEnvironment: testEnvironment.serverEnvironment,
    });
  });

  test('[TLV5-PREAMBLE.03-CLAUDE-SCRIPTED-01] [TLV5-PREAMBLE.04-CLAUDE-SCRIPTED-01] sends the selected prefix once and reconstructs its receipt on Reload and native fork', async () => {
    if (!environment) throw new Error('Scripted Claude environment was not initialized.');
    const { model, serverEnvironment } = environment;
    const prompt = 'Record one synthetic preamble application.';
    const followup = 'Continue without repeating the prefix.';
    const reply = 'CLAUDE_PREAMBLE_COMPLETE';
    const followupReply = 'CLAUDE_PREAMBLE_FOLLOWUP';
    model.scriptTurn([claudeText(reply)]);
    model.scriptTurn([claudeText(followupReply)]);
    const requestStart = model.markRequests();

    await withIntegrationFixture('claude-scripted-preamble-receipt', async (fixture) => {
      const { client, dirs, executionDirs } = fixture;
      const chatId = fixture.newChatId();
      const definitions = [
        { title: 'Selected A', enabled: true, body: 'SYNTHETIC_PREAMBLE_A \u{10437}' },
        { title: 'Selected B', enabled: false, body: 'SYNTHETIC_PREAMBLE_B {{chat_id}}' },
      ];
      let revision = (await client.get<PreamblesSnapshot>('/api/v1/preambles')).revision;
      const selected: AppliedPreambleReference[] = [];
      for (const { title, enabled, body } of definitions) {
        const { snapshot } = await client.post<PreamblesMutationResponse>('/api/v1/preambles', {
          expectedRevision: revision,
          preamble: { title, enabled, content: body, scope: { type: 'global' } },
        });
        revision = snapshot.revision;
        const preamble = snapshot.preambles.find((entry) => entry.title === title);
        if (!preamble) throw new Error(`The catalog did not save ${title}.`);
        selected.unshift({ id: preamble.id, title });
      }

      const initial = await client.startChat({
        ...liveClaudeStartRequest({
          chatId, projectPath: executionDirs.project, command: prompt, permissionMode: 'bypassPermissions',
        }),
        orderedPreambleIds: selected.map(({ id }) => id),
      });
      expect((await client.waitForTurnTerminal(chatId, initial.turnId, { timeoutMs: LIVE_TURN_TIMEOUT_MS })).type)
        .toBe('agent-run-finished');
      const follow = await client.runChat(liveClaudeRunRequest({
        chatId, command: followup, permissionMode: 'bypassPermissions',
      }));
      expect((await client.waitForTurnTerminal(chatId, follow.turnId, { timeoutMs: LIVE_TURN_TIMEOUT_MS })).type)
        .toBe('agent-run-finished');

      const providerInputs = model.requestsSince(requestStart).map(({ lastUserText }) =>
        lastUserText.replace(/^(?:<system-reminder>[\s\S]*?<\/system-reminder>\n\n)*/u, ''));
      const [a, b] = definitions.map(({ body }) => body.replace('{{chat_id}}', chatId));
      expect(providerInputs).toEqual([
        `<garcon-preambles version="1">\n${b}\n\n${a}\n</garcon-preambles>\n\n<!-- garcon-preamble-input --> ${prompt}`,
        followup,
      ]);
      const assertApplied = (page: Awaited<ReturnType<GarconTestClient['getMessages']>>) => {
        expect(userContents(page.messages)).toEqual([prompt, followup]);
        expect(assistantContents(page.messages)).toEqual([reply, followupReply]);
        const notices = page.messages.filter(({ message }) => message.type === 'transcript-notice'
          && message.detail?.type === 'preamble-application');
        expect(notices).toEqual([expect.objectContaining({
          message: expect.objectContaining({ detail: { type: 'preamble-application', preambles: selected } }),
        })]);
        const firstInput = page.messages.find(({ message }) => message.type === 'user-message'
          && message.content === prompt);
        expect(firstInput?.ordinal).toBe(notices[0]!.ordinal + 1);
        expect(JSON.stringify(page.messages)).not.toContain('SYNTHETIC_PREAMBLE_');
      };

      const before = await client.getMessages(chatId);
      assertApplied(before);
      await reloadUntilNativeContains(fixture, chatId, followupReply);
      const reloaded = await client.getMessages(chatId);
      expect(reloaded.transcriptViewId).not.toBe(before.transcriptViewId);
      assertApplied(reloaded);

      const forkId = fixture.newChatId();
      await forkAfterSourceSettles(fixture, chatId, forkId);
      const fork = await client.getMessages(forkId);
      expect(fork.transcriptViewId).not.toBe(reloaded.transcriptViewId);
      assertApplied(fork);
      const [sourceSession, forkSession] = await Promise.all([chatId, forkId].map((id) =>
        waitForPersistedNativeSession({ directories: dirs, chatId: id, agentId: 'claude' })));
      expect(forkSession.agentSessionId).not.toBe(sourceSession.agentSessionId);
      model.assertSettled();
    }, { serverEnvironment });
  }, 60_000);

  test('[TLV5-L10.02-CLAUDE-SCRIPTED-01] reloads the current Claude binding without duplicating the frozen handoff prefix', async () => {
    if (!environment) throw new Error('Scripted Claude environment was not initialized.');
    const { model, serverEnvironment } = environment;
    const originalPrompt = 'Synthetic input for the former owner.';
    const originalReply = `echo:${originalPrompt}`;
    const prompt = 'Synthetic input for the current owner.';
    const reply = 'CLAUDE_AFTER_HANDOFF';
    const nativeOnly = 'CLAUDE_CURRENT_NATIVE_ONLY';
    model.scriptTurn([claudeText(reply)]);

    await withIntegrationFixture('claude-scripted-reload-frozen-prefix', async (fixture) => {
      const { client, dirs, executionDirs } = fixture;
      const chatId = fixture.newChatId();
      const first = await client.startDirectChat({
        chatId,
        content: originalPrompt,
        projectPath: executionDirs.project,
        agent: fixture.directAgents.openAi,
      });
      expect((await client.waitForTurnTerminal(chatId, first.turnId)).type).toBe('agent-run-finished');
      const older = await client.getMessages(chatId);
      expect(userContents(older.messages)).toEqual([originalPrompt]);
      expect(assistantContents(older.messages)).toEqual([originalReply]);

      const owner = (await client.listChats()).sessions.find((chat) => chat.id === chatId);
      if (!owner?.agentOwnershipEpoch) throw new Error('The original binding was not established.');
      const { agentId, model: targetModel, permissionMode, thinkingMode, agentSettings } =
        liveClaudeStartRequest({ chatId, projectPath: executionDirs.project, command: prompt });
      const handoff = await client.runChat({
        clientRequestId: crypto.randomUUID(),
        clientMessageId: crypto.randomUUID(),
        chatId,
        command: prompt,
        handoff: {
          expectedAgentOwnershipEpoch: owner.agentOwnershipEpoch,
          target: { agentId, model: targetModel, permissionMode, thinkingMode, agentSettings },
        },
      });
      expect((await client.waitForTurnTerminal(chatId, handoff.turnId, { timeoutMs: LIVE_TURN_TIMEOUT_MS })).type)
        .toBe('agent-run-finished');
      const before = await client.getMessages(chatId);
      expect(before.transcriptViewId).toBe(older.transcriptViewId);
      expect(userContents(before.messages)).toEqual([originalPrompt, prompt]);
      expect(assistantContents(before.messages)).toEqual([originalReply, reply]);
      const request = model.requests().at(-1);
      expect(request?.lastUserText).toContain(originalPrompt);
      expect(request?.lastUserText).toContain(originalReply);
      expect(request?.lastUserText).toEndWith(prompt);

      const binding = await waitForPersistedNativeSession({ directories: dirs, chatId, agentId: 'claude' });
      const path = binding.nativeSession?.value.path;
      if (typeof path !== 'string') throw new Error('Claude did not establish a native history file.');
      await appendFile(path, `${JSON.stringify({
        type: 'assistant',
        sessionId: binding.agentSessionId,
        uuid: '00000000-0000-4000-8000-000000000011',
        cwd: executionDirs.project,
        timestamp: '2099-01-01T00:00:00.000Z',
        message: { role: 'assistant', content: [{ type: 'text', text: nativeOnly }] },
      })}\n`, 'utf8');

      expect(await client.getMessages(chatId)).toEqual(before);
      await reloadUntilNativeContains(fixture, chatId, nativeOnly);
      const after = await client.getMessages(chatId);
      expect(after.transcriptViewId).not.toBe(before.transcriptViewId);
      expect(userContents(after.messages)).toEqual([originalPrompt, prompt]);
      expect(assistantContents(after.messages)).toEqual([originalReply, reply, nativeOnly]);
      expect(after.messages.slice(0, older.messages.length).map(({ message }) => message))
        .toEqual(older.messages.map(({ message }) => message));
      const afterBinding = await waitForPersistedNativeSession({ directories: dirs, chatId, agentId: 'claude' });
      expect(afterBinding.agentSessionId).toBe(binding.agentSessionId);
      expect(afterBinding.nativeSession).toEqual(binding.nativeSession);
      model.assertSettled();
    }, { serverEnvironment });
  }, 60_000);

  test('stores the session file of a Claude profile chosen by the launcher, then forks without a prompt and reloads from it', async () => {
    if (!environment) throw new Error('Scripted Claude environment was not initialized.');
    const { model } = environment;
    const prompt = 'Synthetic input for a Claude profile the launcher chose.';
    const reply = 'CLAUDE_LAUNCHER_PROFILE_REPLY';
    const nativeOnly = 'CLAUDE_LAUNCHER_PROFILE_NATIVE_ONLY';
    model.scriptTurn([claudeText(reply)]);
    const serverEnvironment = { ...environment.serverEnvironment };
    const profile = relocatedClaudeProfile(serverEnvironment);

    await withIntegrationFixture('claude-scripted-launcher-profile', async (fixture) => {
      const { client, dirs, executionDirs } = fixture;
      const chatId = fixture.newChatId();
      const cursor = client.markEvents();
      const turn = await client.startChat(liveClaudeStartRequest({
        chatId, projectPath: executionDirs.project, command: prompt, permissionMode: 'bypassPermissions',
      }));
      await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker: reply, afterIndex: cursor });

      const inProfile = (id: string) => waitForPersistedChat({
        directories: dirs,
        chatId: id,
        select: (chat) => {
          const path = chat.nativeSession?.value.path;
          const { agentSessionId } = chat;
          return agentSessionId && typeof path === 'string' && path.startsWith(`${profile.directory}/`)
            ? { ...chat, agentSessionId, path }
            : null;
        },
        timeoutMessage: `Chat ${id} did not store the session file of the relocated Claude profile.`,
      });
      const binding = await inProfile(chatId);
      let sourceRows: string[] = [];
      for (const deadline = Date.now() + LIVE_TURN_TIMEOUT_MS; ; await Bun.sleep(25)) {
        sourceRows = conversationalRows(await profile.transcript(binding.agentSessionId));
        if (sourceRows.includes(reply) || Date.now() >= deadline) break;
      }
      expect(sourceRows).toContain(prompt);
      expect(sourceRows).toContain(reply);

      const forkId = fixture.newChatId();
      await client.forkChat({ sourceChatId: chatId, chatId: forkId });
      const fork = await client.getMessages(forkId);
      expect(userContents(fork.messages)).toEqual([prompt]);
      expect(assistantContents(fork.messages)).toContain(reply);
      const forkBinding = await inProfile(forkId);
      expect(forkBinding.agentSessionId).not.toBe(binding.agentSessionId);
      expect(conversationalRows(await profile.transcript(forkBinding.agentSessionId))).toEqual(sourceRows);
      expect(await profile.launches()).toEqual([{ resume: null, session: binding.agentSessionId, at: null, fork: false }]);

      await appendFile(binding.path, `${JSON.stringify({
        type: 'assistant',
        sessionId: binding.agentSessionId,
        uuid: '00000000-0000-4000-8000-000000000021',
        cwd: executionDirs.project,
        timestamp: '2099-01-01T00:00:00.000Z',
        message: { role: 'assistant', content: [{ type: 'text', text: nativeOnly }] },
      })}\n`, 'utf8');
      await reloadUntilNativeContains(fixture, chatId, nativeOnly);
      const reloaded = await client.getMessages(chatId);
      expect(userContents(reloaded.messages)).toEqual([prompt]);
      expect(assistantContents(reloaded.messages)).toEqual([reply, nativeOnly]);
      model.assertSettled();
    }, {
      serverEnvironment,
      prepareWorkspace: (dirs) => profile.install(dirs.home),
    });
  }, 120_000);

  test('[TLV5-L10.02-CLAUDE-SCRIPTED-02] reloads only the current Claude session after switching away and back', async () => {
    if (!environment) throw new Error('Scripted Claude environment was not initialized.');
    const { model, serverEnvironment } = environment;
    const first = 'Synthetic input to the retired Claude session.';
    const firstReply = 'CLAUDE_RETIRED_REPLY';
    const middle = 'Synthetic input to the intermediate provider.';
    const middleReply = 'DIRECT_INTERMEDIATE_REPLY';
    const last = 'Synthetic input to the current Claude session.';
    const lastReply = 'CLAUDE_CURRENT_REPLY';
    const retiredOnly = 'CLAUDE_OLD_EXTERNAL_WRITE';
    const currentOnly = 'CLAUDE_CURRENT_EXTERNAL_WRITE';

    await withIntegrationFixture('claude-reload-current-binding', async (fixture) => {
      const { client, dirs, executionDirs } = fixture;
      const chatId = fixture.newChatId();
      const projectPath = executionDirs.project;
      const target = liveClaudeStartRequest({
        chatId, projectPath, command: first, permissionMode: 'bypassPermissions',
      });
      model.scriptTurn([claudeText(firstReply)]);
      const firstCursor = client.markEvents();
      const initial = await client.startChat(target);
      await waitForVisibleResponse({
        fixture, chatId, turnId: initial.turnId, marker: firstReply, afterIndex: firstCursor,
      });
      const retired = await waitForPersistedNativeSession({ directories: dirs, chatId, agentId: 'claude' });
      const retiredPath = retired.nativeSession?.value.path;
      if (typeof retiredPath !== 'string') throw new Error('The retired Claude history has no native path.');
      await waitForClaudeNativeReply(retiredPath, firstReply);

      const direct = fixture.directAgents.anthropic;
      const middleCursor = client.markEvents();
      const held = fixture.fakeProviders.anthropic.holdNext({ model: direct.provider.model });
      let intermediate;
      try {
        intermediate = await client.handoffDirectChat({ chatId, content: middle, agent: direct });
        await held.received;
      } finally {
        held.releaseText(middleReply);
      }
      await waitForVisibleResponse({
        fixture, chatId, turnId: intermediate.turnId, marker: middleReply, afterIndex: middleCursor,
      });
      const { chat } = await client.getChatSnapshot(chatId, 0);
      const { agentId, model: targetModel, permissionMode, thinkingMode, agentSettings } = target;
      const handoffRequest = {
        chatId, clientRequestId: crypto.randomUUID(),
        handoff: {
          expectedAgentOwnershipEpoch: chat.agentOwnershipEpoch,
          target: { agentId, model: targetModel, permissionMode, thinkingMode, agentSettings },
        },
      } satisfies AgentHandoffCommandRequest;
      await client.post('/api/v1/chats/agent-handoff', handoffRequest);
      expect((await client.getChatSnapshot(chatId)).chat).toMatchObject({ agentId, permissionMode });
      const frozen = await client.getMessages(chatId);
      const prefix = frozen.messages.filter(({ message }) => message.type !== 'transcript-notice')
        .map(({ message }, index) => ({ ordinal: index + 1, message }));
      expect(prefix.map(({ message }) => message.type)).toEqual([
        'user-message', 'assistant-message', 'agent-switch',
        'user-message', 'assistant-message', 'agent-switch',
      ]);

      model.scriptTurn([claudeText(lastReply)]);
      const lastCursor = client.markEvents();
      const continued = await client.runChat(liveClaudeRunRequest({
        chatId, command: last, permissionMode: 'bypassPermissions',
      }));
      await waitForVisibleResponse({
        fixture, chatId, turnId: continued.turnId, marker: lastReply, afterIndex: lastCursor,
      });
      const current = await waitForPersistedNativeSession({ directories: dirs, chatId, agentId: 'claude' });
      const currentPath = current.nativeSession?.value.path;
      if (typeof currentPath !== 'string') throw new Error('The current Claude history has no native path.');
      expect(current.agentSessionId).not.toBe(retired.agentSessionId);
      expect(currentPath).not.toBe(retiredPath);
      await waitForClaudeNativeReply(currentPath, lastReply);

      for (const [path, sessionId, text, uuid] of [
        [retiredPath, retired.agentSessionId, retiredOnly, '00000000-0000-4000-8000-000000000021'],
        [currentPath, current.agentSessionId, currentOnly, '00000000-0000-4000-8000-000000000022'],
      ] as const) {
        await appendFile(path, `${JSON.stringify({
          type: 'assistant', sessionId, uuid, cwd: projectPath,
          timestamp: '2099-01-01T00:00:00.000Z',
          message: { role: 'assistant', content: [{ type: 'text', text }] },
        })}\n`, 'utf8');
      }
      const before = await client.getMessages(chatId);
      expect(before.transcriptViewId).toBe(frozen.transcriptViewId);
      expect(assistantContents(before.messages)).toEqual([firstReply, middleReply, lastReply]);

      await reloadFromNativeHistory(fixture, chatId);
      const after = await client.getMessages(chatId);
      expect(after.transcriptViewId).not.toBe(before.transcriptViewId);
      expect(after.messages.slice(0, prefix.length)).toEqual(prefix);
      expect(userContents(after.messages)).toEqual([first, middle, last]);
      expect(assistantContents(after.messages)).toEqual([firstReply, middleReply, lastReply, currentOnly]);
      const rows = probeTranscriptLedger(transcriptLedgerPath(dirs.workspace, chatId));
      expect(rows.map(({ ordinal }) => ordinal)).toEqual(rows.map((_, index) => index + 1));
      expect(rows.filter(({ kind }) => kind === 'session')).toHaveLength(1);
      const afterBinding = await waitForPersistedNativeSession({ directories: dirs, chatId, agentId: 'claude' });
      expect(afterBinding.agentSessionId).toBe(current.agentSessionId);
      expect(afterBinding.nativeSession).toEqual(current.nativeSession);
      model.assertSettled();
    }, { serverEnvironment });
  }, 120_000);

  test('[TLV5-FORK.03-CLAUDE-SCRIPTED-01] seeds a materialized fork from native history ahead of the source ledger', async () => {
    if (!environment) throw new Error('Scripted Claude environment was not initialized.');
    const { model, serverEnvironment } = environment;
    const prompt = 'Start a synthetic source for native fork.';
    const reply = 'CLAUDE_FORK_LIVE_REPLY';
    const nativeOnly = 'CLAUDE_FORK_NATIVE_ONLY';
    model.scriptTurn([claudeText(reply)]);

    await withIntegrationFixture('claude-scripted-fork-native-seed', async (fixture) => {
      const { client, dirs, executionDirs } = fixture;
      const chatId = fixture.newChatId();
      const started = await client.startChat(liveClaudeStartRequest({
        chatId, command: prompt, projectPath: executionDirs.project, permissionMode: 'bypassPermissions',
      }));
      expect((await client.waitForTurnTerminal(chatId, started.turnId, { timeoutMs: LIVE_TURN_TIMEOUT_MS })).type)
        .toBe('agent-run-finished');
      const binding = await waitForPersistedNativeSession({ directories: dirs, chatId, agentId: 'claude' });
      const path = binding.nativeSession?.value.path;
      if (typeof path !== 'string') throw new Error('Claude did not establish a native history file.');
      const before = await client.getMessages(chatId);
      expect(assistantContents(before.messages)).toEqual([reply]);
      await appendFile(path, `${JSON.stringify({
        type: 'assistant',
        sessionId: binding.agentSessionId,
        uuid: '00000000-0000-4000-8000-000000000012',
        cwd: executionDirs.project,
        timestamp: '2099-01-01T00:00:00.000Z',
        message: { role: 'assistant', content: [{ type: 'text', text: nativeOnly }] },
      })}\n`, 'utf8');

      const childId = fixture.newChatId();
      await forkAfterSourceSettles(fixture, chatId, childId);
      const childBinding = await waitForPersistedNativeSession({ directories: dirs, chatId: childId, agentId: 'claude' });
      expect(childBinding.agentSessionId).not.toBe(binding.agentSessionId);
      const childPath = childBinding.nativeSession?.value.path;
      if (typeof childPath !== 'string') throw new Error('The materialized fork has no native history file.');
      expect(await readFile(childPath, 'utf8')).toContain(nativeOnly);
      const child = await client.getMessages(childId);
      expect(child.transcriptViewId).not.toBe(before.transcriptViewId);
      expect(userContents(child.messages)).toEqual([prompt]);
      expect(assistantContents(child.messages)).toEqual([reply, nativeOnly]);
      expect(await client.getMessages(chatId)).toEqual(before);
      model.assertSettled();
    }, { serverEnvironment });
  }, 60_000);

  test('preserves parallel tool branches through reload, fork, and resume', async () => {
    if (!environment) throw new Error('Scripted Claude environment was not initialized.');
    const testEnvironment = environment;
    const prompt = 'Read both synthetic parallel files.';
    const reply = 'SCRIPTED_PARALLEL_COMPLETE';
    const resumedPrompt = 'Resume the synthetic parallel history.';
    const resumedReply = 'SCRIPTED_PARALLEL_RESUMED';
    const tools = ['alpha', 'beta'].map((name) => ({
      id: `toolu_parallel_${name}`,
      output: `SCRIPTED_PARALLEL_${name.toUpperCase()}`,
      file: `parallel-${name}.txt`,
    }));

    await withIntegrationFixture('claude-parallel-history', async (fixture) => {
      for (const tool of tools) {
        await writeFile(join(fixture.dirs.project, tool.file), tool.output, 'utf8');
      }
      testEnvironment.model.scriptTurn(tools.map((tool) => claudeToolUse(tool.id, 'Read', {
        file_path: join(fixture.dirs.project, tool.file),
      })));
      testEnvironment.model.scriptTurn((request) => {
        for (const tool of tools) {
          expect(request.toolResults).toContainEqual(expect.objectContaining({
            toolUseId: tool.id,
            content: expect.stringContaining(tool.output),
          }));
        }
        return [claudeText(reply)];
      });
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(liveClaudeStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: prompt,
        permissionMode: 'bypassPermissions',
      }));
      await waitForVisibleResponse({
        fixture, chatId, turnId: turn.turnId, marker: reply, afterIndex: cursor,
      });

      const expectParallelTurn = (transcript: Awaited<ReturnType<GarconTestClient['getMessages']>>) => {
        const calls = messagesOfType(transcript.messages, 'read-tool-use');
        const results = messagesOfType(transcript.messages, 'tool-result');
        expect(calls).toHaveLength(tools.length);
        expect(results).toHaveLength(tools.length);
        expect(countUserContent(transcript.messages, prompt)).toBe(1);
        expect(assistantContents(transcript.messages)).toContain(reply);
        return tools.map((tool) => {
          expect(calls).toContainEqual(expect.objectContaining({
            toolId: tool.id, filePath: join(fixture.dirs.project, tool.file),
          }));
          const result = results.find((candidate) => candidate.toolId === tool.id);
          expect(result?.isError).toBe(false);
          expect(JSON.stringify(result?.content)).toContain(tool.output);
          return result?.content;
        });
      };
      const live = expectParallelTurn(await fixture.client.getMessages(chatId));
      await reloadUntilNativeContains(fixture, chatId, reply);
      expect(expectParallelTurn(await fixture.client.getMessages(chatId))).toEqual(live);

      const binding = await waitForPersistedNativeSession({
        directories: fixture.dirs, chatId, agentId: 'claude',
      });
      const nativePath = binding.nativeSession?.value.path;
      if (typeof nativePath !== 'string') throw new Error('Claude native path was not persisted.');
      const parents = (await readFile(nativePath, 'utf8')).split('\n')
        .filter(Boolean)
        .map((line): unknown => JSON.parse(line))
        .filter(isRecord)
        .filter((entry) => entry.type === 'assistant' || entry.type === 'user')
        .map((entry) => entry.parentUuid)
        .filter((parent): parent is string => typeof parent === 'string');
      expect(new Set(parents).size).toBeLessThan(parents.length);

      const forkChatId = fixture.newChatId();
      await forkAfterSourceSettles(fixture, chatId, forkChatId);
      expect(expectParallelTurn(await fixture.client.getMessages(forkChatId))).toEqual(live);
      const forkBinding = await waitForPersistedNativeSession({
        directories: fixture.dirs, chatId: forkChatId, agentId: 'claude',
      });
      expect(forkBinding.agentSessionId).not.toBe(binding.agentSessionId);

      await fixture.restartGarcon();
      for (const targetChatId of [chatId, forkChatId]) {
        expect(expectParallelTurn(await fixture.client.getMessages(targetChatId))).toEqual(live);
        testEnvironment.model.scriptTurn((request) => {
          expect(request.lastUserText).toContain(resumedPrompt);
          for (const tool of tools) {
            expect(request.toolResults).toContainEqual(expect.objectContaining({
              toolUseId: tool.id,
              content: expect.stringContaining(tool.output),
            }));
          }
          return [claudeText(resumedReply)];
        });
        const resumedCursor = fixture.client.markEvents();
        const resumed = await fixture.client.runChat(liveClaudeRunRequest({
          chatId: targetChatId, command: resumedPrompt, permissionMode: 'bypassPermissions',
        }));
        await waitForVisibleResponse({
          fixture, chatId: targetChatId, turnId: resumed.turnId,
          marker: resumedReply, afterIndex: resumedCursor,
        });
      }
      testEnvironment.model.assertSettled();
    }, { serverEnvironment: testEnvironment.serverEnvironment });
  }, 60_000);

  test('keeps provider-origin native rows out of an explicit reload', async () => {
    if (!environment) throw new Error('Scripted Claude environment was not initialized.');
    const testEnvironment = environment;
    const prompt = 'SCRIPTED_CLAUDE_ORIGIN_FILTER_PROMPT';
    const reply = 'SCRIPTED_CLAUDE_ORIGIN_FILTER_REPLY';
    const providerText = 'SCRIPTED_CLAUDE_ORIGIN_FILTER_PROVIDER_ROW';
    testEnvironment.model.scriptTurn([claudeText(reply)]);

    await withIntegrationFixture('claude-origin-reload-filter', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(liveClaudeStartRequest({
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
      await reloadUntilNativeHasRows(fixture, chatId, (rows) =>
        userContents(rows).includes(prompt) && assistantContents(rows).includes(reply),
      'the baseline prompt and reply before adding provider rows');

      const binding = await waitForPersistedNativeSession({
        directories: fixture.dirs,
        chatId,
        agentId: 'claude',
      });
      const nativePath = binding.nativeSession?.value.path;
      if (typeof nativePath !== 'string') throw new Error('Claude native path was not persisted.');
      const providerEntry = {
        parentUuid: null,
        isSidechain: false,
        userType: 'external',
        cwd: fixture.dirs.project,
        sessionId: binding.agentSessionId,
        version: '2.1.280',
        type: 'user',
        message: { role: 'user', content: providerText },
        uuid: '00000000-0000-4000-8000-000000000280',
        timestamp: '2099-01-01T00:00:00.000Z',
        origin: { kind: 'peer', from: 'synthetic-peer' },
      };
      await appendFile(
        nativePath,
        [providerEntry, {
          sessionId: binding.agentSessionId,
          version: '2.1.319',
          type: 'attachment',
          uuid: '00000000-0000-4000-8000-000000000319',
          timestamp: '2099-01-01T00:00:01.000Z',
          attachment: {
            type: 'queued_command', commandMode: 'prompt',
            prompt: `${providerText}_QUEUED`,
            origin: { kind: 'peer', from: 'synthetic-peer' },
            isMeta: true,
          },
        }].map((entry) => `${JSON.stringify(entry)}\n`).join(''),
        'utf8',
      );

      await fixture.client.reloadChat(chatId);
      const reloaded = await fixture.client.getMessages(chatId);
      expect(userContents(reloaded.messages)).toEqual([prompt]);
      expect(assistantContents(reloaded.messages)).toContain(reply);
      expect(JSON.stringify(reloaded.messages)).not.toContain(providerText);
      testEnvironment.model.assertSettled();
    }, {
      serverEnvironment: testEnvironment.serverEnvironment,
    });
  }, 120_000);

  test('repairs stale registry session metadata from the ledger before resume', async () => {
    if (!environment) throw new Error('Scripted Claude environment was not initialized.');
    const testEnvironment = environment;
    const firstReply = `SCRIPTED_CLAUDE_CACHE_FIRST_${crypto.randomUUID().replaceAll('-', '')}`;
    const secondReply = `SCRIPTED_CLAUDE_CACHE_SECOND_${crypto.randomUUID().replaceAll('-', '')}`;
    testEnvironment.model.scriptTurn([claudeText(firstReply)]);
    testEnvironment.model.scriptTurn([claudeText(secondReply)]);

    await withIntegrationFixture('claude-session-cache-repair', async (fixture) => {
      const chatId = fixture.newChatId();
      const firstCursor = fixture.client.markEvents();
      const first = await fixture.client.startChat(liveClaudeStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: 'Establish the scripted native session.',
        permissionMode: 'bypassPermissions',
      }));
      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: first.turnId,
        marker: firstReply,
        afterIndex: firstCursor,
      });
      const authoritative = await waitForPersistedNativeSession({
        directories: fixture.dirs,
        chatId,
        agentId: 'claude',
      });

      await fixture.restartGarcon({
        beforeStart: async () => {
          const registryPath = join(fixture.dirs.workspace, 'chats.json');
          const registry = JSON.parse(await readFile(registryPath, 'utf8')) as {
            sessions: Record<string, Record<string, unknown>>;
          };
          const chat = registry.sessions[chatId];
          if (!chat) throw new Error(`Claude chat ${chatId} was not persisted.`);
          chat.agentSessionId = null;
          chat.nativeSession = null;
          chat.nativeSeedReceipt = null;
          await writeFile(registryPath, JSON.stringify(registry), 'utf8');
        },
      });

      expect(assistantContents((await fixture.client.getMessages(chatId)).messages)).toContain(
        firstReply,
      );
      const secondCursor = fixture.client.markEvents();
      const second = await fixture.client.runChat(liveClaudeRunRequest({
        chatId,
        command: 'Resume the repaired scripted native session.',
        permissionMode: 'bypassPermissions',
      }));
      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: second.turnId,
        marker: secondReply,
        afterIndex: secondCursor,
      });
      const repaired = await waitForPersistedNativeSession({
        directories: fixture.dirs,
        chatId,
        agentId: 'claude',
      });
      expect(repaired.agentSessionId).toBe(authoritative.agentSessionId);
      expect(repaired.nativeSession).toEqual(authoritative.nativeSession);
      testEnvironment.model.assertSettled();
    }, {
      serverEnvironment: testEnvironment.serverEnvironment,
    });
  }, 60_000);

  test('resumes a forked native session after server restart', async () => {
    if (!environment) throw new Error('Scripted Claude environment was not initialized.');
    const testEnvironment = environment;
    const sourcePrompt = marker('FORK_RESTART_SOURCE_PROMPT');
    const sourceReply = marker('FORK_RESTART_SOURCE_REPLY');
    const resumedPrompt = marker('FORK_RESTART_RESUMED_PROMPT');
    const resumedReply = marker('FORK_RESTART_RESUMED_REPLY');
    testEnvironment.model.scriptTurn([claudeText(sourceReply)]);

    await withIntegrationFixture('claude-fork-restart-resume', async (fixture) => {
      const sourceChatId = fixture.newChatId();
      const sourceCursor = fixture.client.markEvents();
      const source = await fixture.client.startChat(liveClaudeStartRequest({
        chatId: sourceChatId,
        projectPath: fixture.dirs.project,
        command: sourcePrompt,
        permissionMode: 'bypassPermissions',
      }));
      await waitForVisibleResponse({
        fixture,
        chatId: sourceChatId,
        turnId: source.turnId,
        marker: sourceReply,
        afterIndex: sourceCursor,
      });

      const forkChatId = fixture.newChatId();
      await forkAfterSourceSettles(fixture, sourceChatId, forkChatId);
      const nativeBeforeRestart = await waitForPersistedNativeSession({
        directories: fixture.dirs,
        chatId: forkChatId,
        agentId: 'claude',
      });

      await fixture.restartGarcon();
      testEnvironment.model.scriptTurn((request) => {
        expect(request.lastUserText).toContain(resumedPrompt);
        expect(JSON.stringify(request.body.messages)).toContain(sourcePrompt);
        expect(JSON.stringify(request.body.messages)).toContain(sourceReply);
        return [claudeText(resumedReply)];
      });
      const resumedCursor = fixture.client.markEvents();
      const resumed = await fixture.client.runChat(liveClaudeRunRequest({
        chatId: forkChatId,
        command: resumedPrompt,
        permissionMode: 'bypassPermissions',
      }));
      await waitForVisibleResponse({
        fixture,
        chatId: forkChatId,
        turnId: resumed.turnId,
        marker: resumedReply,
        afterIndex: resumedCursor,
      });

      const transcript = await fixture.client.getMessages(forkChatId);
      expect(userContents(transcript.messages)).toEqual([sourcePrompt, resumedPrompt]);
      expect(assistantContents(transcript.messages)).toEqual(expect.arrayContaining([
        sourceReply,
        resumedReply,
      ]));
      const nativeAfterResume = await waitForPersistedNativeSession({
        directories: fixture.dirs,
        chatId: forkChatId,
        agentId: 'claude',
      });
      expect(nativeAfterResume.agentSessionId).toBe(nativeBeforeRestart.agentSessionId);
      expect(nativeAfterResume.nativeSession).toEqual(nativeBeforeRestart.nativeSession);
      expect(userContents((await fixture.client.getMessages(sourceChatId)).messages)).toEqual([
        sourcePrompt,
      ]);
      testEnvironment.model.assertSettled();
    }, {
      serverEnvironment: testEnvironment.serverEnvironment,
    });
  }, 60_000);

  test('correlates a queued answer within each replacement transcript view', async () => {
    if (!environment) throw new Error('Scripted Claude environment was not initialized.');
    const testEnvironment = environment;
    const sourcePrompt = marker('RELOAD_CORRELATION_SOURCE_PROMPT');
    const sourceReply = marker('RELOAD_CORRELATION_SOURCE_REPLY');
    const queuedPrompt = marker('RELOAD_CORRELATION_QUEUED_PROMPT');
    const queuedReply = marker('RELOAD_CORRELATION_QUEUED_REPLY');
    const held = testEnvironment.model.scriptHeldTurn([claudeText(sourceReply)]);
    testEnvironment.model.scriptTurn([claudeText(queuedReply)]);

    await withIntegrationFixture('claude-reload-view-correlation', async (fixture) => {
      const chatId = fixture.newChatId();
      const sourceCursor = fixture.client.markEvents();
      const source = await fixture.client.startChat(liveClaudeStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: sourcePrompt,
        permissionMode: 'bypassPermissions',
      }));
      await held.requested;
      const queueCursor = fixture.client.markEvents();
      await fixture.client.enqueueNew(chatId, queuedPrompt);
      held.release();

      expect((await fixture.client.waitForTurnTerminal(chatId, source.turnId, {
        afterIndex: sourceCursor,
        timeoutMs: LIVE_TURN_TIMEOUT_MS,
      })).type).toBe('agent-run-finished');
      const queuedInput = await fixture.client.waitForCommittedUserInput(
        chatId,
        queuedPrompt,
        { afterIndex: queueCursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
      );
      expect((await fixture.client.waitForTurnTerminal(chatId, undefined, {
        afterIndex: fixture.client.events().lastIndexOf(queuedInput) + 1,
        timeoutMs: LIVE_TURN_TIMEOUT_MS,
      })).type).toBe('agent-run-finished');

      const live = await fixture.client.getMessages(chatId);
      const liveQueuedPrompt = live.messages.find((entry) =>
        entry.message.type === 'user-message' && entry.message.content === queuedPrompt);
      if (!liveQueuedPrompt) throw new Error('Live queued prompt was not committed.');
      const reloaded = await reloadUntilNativeHasRows(fixture, chatId, (rows) => {
        const replies = assistantContents(rows);
        return userContents(rows).includes(queuedPrompt)
          && replies.includes(sourceReply) && replies.includes(queuedReply);
      }, 'the queued prompt and both scripted replies');
      const reloadedQueuedPrompt = reloaded.messages.find((entry) =>
        entry.message.type === 'user-message' && entry.message.content === queuedPrompt);
      if (!reloadedQueuedPrompt) throw new Error('Reloaded queued prompt was not imported.');

      expect(reloadedQueuedPrompt.ordinal).not.toBe(liveQueuedPrompt.ordinal);
      expect(userContents(reloaded.messages)).toEqual([sourcePrompt, queuedPrompt]);
      expect(assistantContents(reloaded.messages)).toEqual([sourceReply, queuedReply]);
      testEnvironment.model.assertSettled();
    }, {
      serverEnvironment: testEnvironment.serverEnvironment,
    });
  }, 60_000);
});

function marker(label: string): string {
  return `SCRIPTED_CLAUDE_${label}_${crypto.randomUUID().replaceAll('-', '')}`;
}

async function waitForClaudeNativeReply(path: string, reply: string): Promise<void> {
  const file = Bun.file(path);
  const deadline = Date.now() + LIVE_TURN_TIMEOUT_MS;
  while (Date.now() < deadline) {
    if (await file.exists() && (await file.text()).split('\n').slice(0, -1).some((line) => {
      if (line.length === 0) return false;
      const entry: unknown = JSON.parse(line);
      return isRecord(entry) && entry.type === 'assistant'
        && isRecord(entry.message) && Array.isArray(entry.message.content)
        && entry.message.content.some((part: unknown) =>
          isRecord(part) && part.type === 'text' && part.text === reply);
    })) return;
    await Bun.sleep(25);
  }
  throw new Error(`Claude did not persist ${reply} in its native history.`);
}

function expectToolTurn(
  transcript: Awaited<ReturnType<GarconTestClient['getMessages']>>,
  command: string,
  expectedOutput: string,
  reply: string,
  prompt: string,
): { readonly command: string; readonly content: Record<string, unknown>; readonly isError: boolean } {
  const bash = messagesOfType(transcript.messages, 'bash-tool-use').find(
    (message) => message.command === command,
  );
  if (!bash) throw new Error('Claude shell tool use was not rendered.');
  const result = messagesOfType(transcript.messages, 'tool-result').find(
    (message) => message.toolId === bash.toolId,
  );
  expect(result?.isError).toBe(false);
  expect(JSON.stringify(result?.content)).toContain(expectedOutput);
  expect(assistantContents(transcript.messages).some((content) => content.includes(reply))).toBe(true);
  expect(countUserContent(transcript.messages, prompt)).toBe(1);
  if (!result) throw new Error('Claude shell tool result was not rendered.');
  return {
    command: bash.command,
    content: result.content,
    isError: result.isError,
  };
}
