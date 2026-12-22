import { expect, test } from 'bun:test';
import { readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import type { AgentTurnCommandResponse } from '../../../contract/chat-command-contracts.js';
import type { ModelCatalogResponse } from '../../../contract/model-catalog.js';
import { messagesOfType } from '../../support/chat-assertions.js';
import { claudeText, claudeToolUse } from '../../support/fake-claude-model.js';
import { withIntegrationFixture, type IntegrationDirectories } from '../../support/integration-fixture.js';
import { waitForVisibleResponse } from '../../support/live-agent.js';
import { liveClaudeRunRequest, liveClaudeStartRequest } from '../../support/live-claude.js';
import { createLiveClaudeProtocolProbe } from '../../support/live-claude-protocol-probe.js';
import { waitForPersistedNativeSession } from '../../support/persisted-chat.js';
import { startScriptedClaudeTestEnvironment } from '../../support/scripted-claude.js';
import { rejectionOf, throwingRejectionOf } from '../../support/promise-assertions.js';

test.each([
  ['claude-opus-5-6', 'Opus 5.6'],
  ['claude-opus-5-6[1000k]', 'Opus 5.6 (1M)'],
  ['claude-opus-5-5', 'Opus 5.5'],
  ['claude-sonnet-5-6', 'Sonnet 5.6'],
  ['claude-sonnet-5-6[1000k]', 'Sonnet 5.6 (1M)'],
  ['claude-sonnet-5-5', 'Sonnet 5.5'],
  ['claude-haiku-5-5', 'Haiku 5.5'],
  ['claude-fable-5-2', 'Fable 5.2'],
])('Claude offers %s and sends its exact ID to the model', async (model, label) => {
  const environment = await startScriptedClaudeTestEnvironment();
  try {
    await withIntegrationFixture('claude-explicit-model', async (fixture) => {
      const { client } = fixture;
      const { catalog } = await client.get<ModelCatalogResponse>(`/api/v1/models?agent=claude&executorId=${client.executorId}`);
      const claude = catalog.agents.find(agent => agent.id === 'claude');
      expect(claude?.defaultModel).toBe('opus');
      expect(claude?.models.find(option => option.value === model)).toMatchObject({ label, supportsImages: true });

      const chatId = fixture.newChatId();
      const reply = 'The selected model responded.';
      environment.model.scriptTurn([claudeText(reply)]);
      const cursor = client.markEvents();
      const turn = await client.startChat({
        ...liveClaudeStartRequest({ chatId, projectPath: fixture.executionDirs.project, command: 'Confirm selection.' }),
        model,
      });
      await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker: reply, afterIndex: cursor });
      expect(environment.model.requests().map(request => request.body.model)).toEqual([model.split('[')[0]]);
      environment.model.assertSettled();
    }, { serverEnvironment: environment.serverEnvironment });
  } finally {
    environment.dispose();
  }
}, 60_000);

test('Claude rejects invalid initial models consistently before creating a chat', async () => {
  const environment = await startScriptedClaudeTestEnvironment();
  try {
    await withIntegrationFixture('claude-model-context-start-validation', async (fixture) => {
      const chatId = fixture.newChatId();
      const request = {
        ...liveClaudeStartRequest({ chatId, projectPath: fixture.dirs.project, command: 'Confirm the model.' }),
        model: 'custom[99k]',
      };
      for (let attempt = 0; attempt < 2; attempt += 1) {
        expect(await rejectionOf(fixture.client.startChat(request))).toMatchObject({
          status: 422,
          body: { errorCode: 'VALIDATION_FAILED', retryable: false },
        });
      }
      expect(await rejectionOf(fixture.client.getChatSnapshot(chatId))).toMatchObject({ status: 404 });
      expect(environment.model.requests()).toHaveLength(0);
      expect(fixture.executionLogs.filter(line => line.includes('Spawning Claude CLI'))).toHaveLength(0);

      const reply = 'The initial model is corrected.';
      environment.model.scriptTurn([claudeText(reply)]);
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat({ ...request, model: 'custom[922k]' });
      await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker: reply, afterIndex: cursor });
      environment.model.assertSettled();
    }, { serverEnvironment: environment.serverEnvironment });
  } finally {
    environment.dispose();
  }
}, 60_000);

test('Claude validates unstarted chat settings before persistence and can start after correction', async () => {
  const environment = await startScriptedClaudeTestEnvironment();
  const chatId = '1786120000000003';
  try {
    await withIntegrationFixture('claude-model-context-validation', async (fixture) => {
      await fixture.restartGarcon({ beforeStart: () => prepareUnstartedClaudeChat(
        { ...fixture.executionDirs, workspace: fixture.dirs.workspace }, chatId, fixture.client.executorId,
      ) });
      expect(await throwingRejectionOf(fixture.client.patch('/api/v1/chats/model', { chatId, model: 'custom[99k]' }))).toThrow(/returned 422:.*context suffix/);
      const registry = JSON.parse(await readFile(join(fixture.dirs.workspace, 'chats.json'), 'utf8'));
      expect(registry.sessions[chatId]).toMatchObject({ model: 'custom[1m]', agentSessionId: null });

      const model = 'custom[922k]';
      await fixture.client.patch('/api/v1/chats/model', { chatId, model });
      const reply = 'The corrected model is ready.';
      environment.model.scriptTurn([claudeText(reply)]);
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.runChat({
        ...liveClaudeRunRequest({ chatId, command: 'Confirm the corrected model.' }),
        model,
      });
      await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker: reply, afterIndex: cursor });
      expect(environment.model.requests().at(-1)?.body.model).toBe('custom');
      environment.model.assertSettled();
    }, {
      serverEnvironment: environment.serverEnvironment,
    });
  } finally {
    environment.dispose();
  }
}, 60_000);

for (const { suffix, nextSuffix, expectsCompaction } of [
  { suffix: '[922k]', nextSuffix: '[922k]', expectsCompaction: true },
  { suffix: '[1m]', nextSuffix: '[1m]', expectsCompaction: false },
  { suffix: '[1000k]', nextSuffix: '[922k]', expectsCompaction: true },
]) {
  test(`Claude applies the ${suffix} to ${nextSuffix} compaction policy through a real tool turn`, async () => {
    const environment = await startScriptedClaudeTestEnvironment();
    const serverEnvironment = {
      ...environment.serverEnvironment,
      CLAUDE_CODE_AUTO_COMPACT_WINDOW: '1000000',
    };
    const probe = createLiveClaudeProtocolProbe(serverEnvironment);
    const model = `integration-context-model${suffix}`;
    const reply = 'The scripted context turn is complete.';
    const referenceNote = 'Synthetic context entry for the scripted compaction test.';
    const summary = 'The previous turn recorded synthetic reference notes.';
    try {
      const firstReply = 'The initial reference notes are recorded.';
      const historyReply = 'The reference notes are recorded.';
      environment.model.scriptTurn([claudeText(firstReply)]);
      environment.model.scriptTurn([claudeText(historyReply)], { inputTokens: 900_000 });
      if (expectsCompaction) {
        environment.model.scriptTurn([claudeText(summary)]);
      }
      environment.model.scriptTurn([
        claudeToolUse('toolu_context_budget', 'Bash', { command: 'echo context-check' }),
      ]);
      environment.model.scriptTurn([claudeText(reply)]);

      await withIntegrationFixture('claude-model-context-budget', async (fixture) => {
        const chatId = fixture.newChatId();
        const historyCursor = fixture.client.markEvents();
        const historyTurn = await fixture.client.startChat({
          ...liveClaudeStartRequest({
            chatId,
            projectPath: fixture.dirs.project,
            command: 'Record these reference notes for a later turn:\n'
              + `${referenceNote}\n`.repeat(4_000),
            permissionMode: 'bypassPermissions',
          }),
          model,
        });
        await waitForVisibleResponse({
          fixture, chatId, turnId: historyTurn.turnId, marker: firstReply, afterIndex: historyCursor,
        });
        const accumulatedCursor = fixture.client.markEvents();
        const accumulated = await fixture.client.runChat({
          ...liveClaudeRunRequest({
            chatId, command: 'Acknowledge the recorded reference notes.', permissionMode: 'bypassPermissions',
          }),
          model,
        });
        await waitForVisibleResponse({
          fixture, chatId, turnId: accumulated.turnId, marker: historyReply, afterIndex: accumulatedCursor,
        });
        const nextModel = `integration-context-model${nextSuffix}`;
        if (nextModel !== model) {
          await fixture.client.patch('/api/v1/chats/model', { chatId, model: nextModel });
        }
        const cursor = fixture.client.markEvents();
        const turn = await fixture.client.runChat({
          ...liveClaudeRunRequest({
            chatId,
            command: 'Run the scripted command, then report completion.',
            permissionMode: 'bypassPermissions',
          }),
          model: nextModel,
        });
        await waitForVisibleResponse({
          fixture, chatId, turnId: turn.turnId, marker: reply, afterIndex: cursor,
        });
        const requests = environment.model.requests();
        expect(requests).toHaveLength(expectsCompaction ? 5 : 4);
        const finalHistory = JSON.stringify(requests.at(-1)?.body.messages);
        if (expectsCompaction) {
          expect(finalHistory).toContain(summary);
          expect(finalHistory).not.toContain(referenceNote);
        } else {
          expect(finalHistory).toContain(referenceNote);
        }
        expect(requests.every(request =>
          request.body.model === 'integration-context-model')).toBe(true);
        expect(fixture.executionLogs.filter(line => line.includes('Spawning Claude CLI'))).toHaveLength(1);
        const boundaries = (await probe.readContextObservations()).filter(entry => entry.type === 'compact-boundary');
        expect(boundaries).toHaveLength(expectsCompaction ? 1 : 0);
        const liveMessages = fixture.client.eventsSince(cursor).flatMap(event =>
          event.type === 'chat-messages' && event.chatId === chatId ? event.messages : []);
        const compactions = messagesOfType(liveMessages, 'compaction');
        expect(compactions).toHaveLength(boundaries.length);
        if (expectsCompaction) {
          expect(compactions[0]?.trigger).toBe('auto');
          expect(compactions[0]?.summary).toContain(summary);
        }
        expect(await Bun.file(join(fixture.executionDirs.home, '.claude', 'settings.json')).exists()).toBe(false);
        environment.model.assertSettled();
      }, {
        serverEnvironment,
        prepareWorkspace: probe.prepareWorkspace,
      });
    } finally {
      environment.dispose();
    }
  }, 60_000);
}

test('Claude updates custom and known model caps in place and restarts for automatic policy', async () => {
  const environment = await startScriptedClaudeTestEnvironment();
  const probe = createLiveClaudeProtocolProbe(environment.serverEnvironment, {
    flagEnvironment: { GARCON_SYNTHETIC_CONTEXT_FLAG: 'retained' },
  });
  try {
    await withIntegrationFixture('claude-model-context-switch', async (fixture) => {
      const chatId = fixture.newChatId();
      let sessionId: string | undefined;
      const selections = [
        { model: 'first[922k]', expectedLaunches: 1 },
        { model: 'second[922k]', expectedLaunches: 1 },
        { model: 'second[850k]', expectedLaunches: 1 },
        { model: 'third[950k]', expectedLaunches: 1 },
        { model: 'third[1m]', expectedLaunches: 2 },
        { model: 'third[900k]', expectedLaunches: 3 },
        { model: 'third[800k]', expectedLaunches: 3 },
        { model: 'claude-opus-5-5[922k]', expectedLaunches: 3 },
        { model: 'claude-opus-5-5[850k]', expectedLaunches: 3 },
      ];
      for (const [index, { model, expectedLaunches }] of selections.entries()) {
        const reply = `Scripted model switch ${index} complete.`;
        environment.model.scriptTurn([claudeText(reply)]);
        const cursor = fixture.client.markEvents();
        const command = `Respond to scripted model switch ${index}.`;
        let turn: AgentTurnCommandResponse;
        if (index === 0) {
          turn = await fixture.client.startChat({
            ...liveClaudeStartRequest({ chatId, command, projectPath: fixture.dirs.project }),
            model,
          });
        } else {
          await fixture.client.patch('/api/v1/chats/model', { chatId, model });
          turn = await fixture.client.runChat({ ...liveClaudeRunRequest({ chatId, command }), model });
        }
        await waitForVisibleResponse({
          fixture, chatId, turnId: turn.turnId, marker: reply, afterIndex: cursor,
        });
        const persisted = await waitForPersistedNativeSession({
          directories: fixture.dirs, chatId, agentId: 'claude',
        });
        if (!persisted.agentSessionId) throw new Error('Claude session was not persisted.');
        if (sessionId === undefined) sessionId = persisted.agentSessionId;
        expect(persisted.agentSessionId).toBe(sessionId);
        expect((await fixture.client.getChatSnapshot(chatId)).chat.model).toBe(model);
        expect(environment.model.requests().at(-1)?.body.model).toBe(model.split('[')[0]);
        const launches = fixture.executionLogs.filter(line => line.includes('Spawning Claude CLI'));
        expect(launches).toHaveLength(expectedLaunches);
      }
      const transcript = await fixture.client.getMessages(chatId);
      expect(messagesOfType(transcript.messages, 'user-message')).toHaveLength(selections.length);
      expect(await throwingRejectionOf(fixture.client.patch('/api/v1/chats/model', { chatId, model: 'third[99k]' }))).toThrow(/returned 422:.*context suffix/);
      expect((await fixture.client.getChatSnapshot(chatId)).chat.model).toBe('claude-opus-5-5[850k]');
      expect(fixture.executionLogs.filter(line => line.includes('Claude context window updated without restarting')))
        .toHaveLength(5);
      expect(fixture.executionLogs.some(line => line.includes('Claude context-window update failed'))).toBe(false);
      const observations = await probe.readContextObservations();
      const windows = observations.filter(entry => entry.type === 'context-window');
      expect(windows.map(entry => ({ model: entry.model, source: entry.source, window: entry.window })))
        .toEqual([
          { model: 'second[1m]', source: 'env', window: 850_000 },
          { model: 'third[1m]', source: 'env', window: 950_000 },
          { model: 'third[1m]', source: 'env', window: 800_000 },
          { model: 'claude-opus-5-5', source: 'env', window: 922_000 },
          { model: 'claude-opus-5-5', source: 'env', window: 850_000 },
        ]);
      expect(windows[0]?.processId).toBe(windows[1]?.processId);
      expect(windows[2]?.processId).not.toBe(windows[1]?.processId);
      const environments = observations.filter(entry => entry.type === 'flag-environment');
      expect(environments).toHaveLength(5);
      expect(environments.every(entry => entry.keys.includes('GARCON_SYNTHETIC_CONTEXT_FLAG'))).toBe(true);
      expect(await Bun.file(join(fixture.executionDirs.home, '.claude', 'settings.json')).exists()).toBe(false);
      environment.model.assertSettled();
    }, { serverEnvironment: environment.serverEnvironment, prepareWorkspace: probe.prepareWorkspace });
  } finally {
    environment.dispose();
  }
}, 60_000);

test('Claude retires a mutated process when runtime cap verification fails and delivers the prompt once', async () => {
  const environment = await startScriptedClaudeTestEnvironment();
  const probe = createLiveClaudeProtocolProbe(environment.serverEnvironment, { invalidateContextUsage: true });
  try {
    await withIntegrationFixture('claude-model-context-fallback', async fixture => {
      const chatId = fixture.newChatId();
      const initialReply = 'The initial fallback fixture is ready.';
      environment.model.scriptTurn([claudeText(initialReply)]);
      const initialCursor = fixture.client.markEvents();
      const initial = await fixture.client.startChat({
        ...liveClaudeStartRequest({ chatId, projectPath: fixture.dirs.project, command: 'Initialize the fallback fixture.' }),
        model: 'first[922k]',
      });
      await waitForVisibleResponse({ fixture, chatId, turnId: initial.turnId, marker: initialReply, afterIndex: initialCursor });
      const before = await waitForPersistedNativeSession({ directories: fixture.dirs, chatId, agentId: 'claude' });
      const model = 'second[850k]';
      await fixture.client.patch('/api/v1/chats/model', { chatId, model });
      const reply = 'The fallback turn completed once.';
      environment.model.scriptTurn([claudeText(reply)]);
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.runChat({
        ...liveClaudeRunRequest({ chatId, command: 'Execute the fallback verification turn.' }), model,
      });
      await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker: reply, afterIndex: cursor });
      const after = await waitForPersistedNativeSession({ directories: fixture.dirs, chatId, agentId: 'claude' });
      expect(after.agentSessionId).toBe(before.agentSessionId);
      expect(environment.model.requests()).toHaveLength(2);
      expect(environment.model.requests().at(-1)?.body.model).toBe('second');
      expect(fixture.executionLogs.filter(line => line.includes('Spawning Claude CLI'))).toHaveLength(2);
      expect(fixture.executionLogs.filter(line => line.includes('Claude context-window update failed'))).toHaveLength(1);
      const windows = (await probe.readContextObservations()).filter(entry => entry.type === 'context-window');
      expect(windows).toHaveLength(1);
      expect(windows[0]).toMatchObject({ model: 'second[1m]', source: 'env', window: 850_000 });
      const transcript = await fixture.client.getMessages(chatId);
      expect(messagesOfType(transcript.messages, 'user-message')).toHaveLength(2);
      expect(await Bun.file(join(fixture.executionDirs.home, '.claude', 'settings.json')).exists()).toBe(false);
      environment.model.assertSettled();
    }, { serverEnvironment: environment.serverEnvironment, prepareWorkspace: probe.prepareWorkspace });
  } finally {
    environment.dispose();
  }
}, 60_000);

async function prepareUnstartedClaudeChat(dirs: IntegrationDirectories, chatId: string, executorId: string): Promise<void> {
  await writeFile(join(dirs.workspace, 'chats.json'), JSON.stringify({
    version: 6,
    sessions: {
      [chatId]: {
        agentId: 'claude',
        executorId,
        model: 'custom[1m]',
        projectPath: dirs.project,
        agentOwnershipEpoch: '00000000-0000-4000-8000-000000000003',
        agentSessionId: null,
        nativeSession: null,
        nativeSeedReceipt: null,
        apiProviderId: null,
        modelEndpointId: null,
        modelProtocol: null,
        agentSettingsById: {},
        permissionMode: 'default',
        thinkingMode: 'low',
        tags: [],
        carryOverSegments: [],
        carryOverMigrationQuarantine: null,
        lastReadAt: null,
        parentChatId: null,
        lineage: null,
      },
    },
  }));
}
