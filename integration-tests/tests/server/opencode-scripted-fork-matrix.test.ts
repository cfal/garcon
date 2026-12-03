import { afterEach, beforeEach, describe, expect, test } from 'bun:test';
import { existsSync, watch } from 'node:fs';
import { join } from 'node:path';
import { tcpLinkProxy } from '../../../server/legacy/server/remote/__tests__/tcp-link-proxy.js';
import { assistantContents, userContents } from '../../support/chat-assertions.js';
import { withTimeout } from '../../support/deferred.js';
import { BULK_BACKENDS, observePending, waitForBulk } from '../../support/executor-bulk-fixture.js';
import { chatCompletionsText } from '../../support/fake-chat-completions-model.js';
import { GarconApiError } from '../../support/garcon-client.js';
import {
  withIntegrationFixture,
  type IntegrationFixtureOptions,
} from '../../support/integration-fixture.js';
import {
  LIVE_TURN_TIMEOUT_MS,
  waitForVisibleResponse,
} from '../../support/live-agent.js';
import { restartWithSeededChat, waitForPersistedNativeSession } from '../../support/persisted-chat.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import {
  OPENCODE_TEST_MODEL,
  openCodeNativeSession,
  readOpenCodeSessionCount,
  readOpenCodeSessionRows,
  scriptedOpenCodeRunRequest,
  scriptedOpenCodeStartRequest,
  startScriptedOpenCodeTestEnvironment,
  type ScriptedOpenCodeTestEnvironment,
} from '../../support/scripted-opencode.js';

// Fork matrix against the real binary: a fork taken while the first model
// request is still held seeds only the committed prefix, a never-run chat
// forks as an unmaterialized child that starts fresh, a settled fork carries
// the materialized prefix, and a fork of a settled child preserves the chain.
let environment: ScriptedOpenCodeTestEnvironment | undefined;

describe.skipIf(process.platform !== 'linux')('scripted OpenCode fork matrix', () => {
  beforeEach(() => {
    environment = startScriptedOpenCodeTestEnvironment();
  });

  afterEach(() => {
    environment?.dispose();
    environment = undefined;
  });

  test('forks immediately after start while the first model request is held', async () => {
    const testEnvironment = requireEnvironment();
    const prompt = marker('IMMEDIATE_PROMPT');
    const reply = marker('IMMEDIATE_REPLY');
    const childPrompt = marker('IMMEDIATE_CHILD_PROMPT');
    const childReply = marker('IMMEDIATE_CHILD_REPLY');
    const held = testEnvironment.model.scriptHeldTurn([chatCompletionsText(reply)]);

    await withIntegrationFixture('opencode-fork-immediate', async (fixture) => {
      const sourceChatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId: sourceChatId,
        projectPath: fixture.dirs.project,
        command: prompt,
      }));
      await held.requested;

      const forkChatId = fixture.newChatId();
      try {
        await fixture.client.forkChat({ sourceChatId, chatId: forkChatId });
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

      // An unmaterialized fork seeds its committed prefix inline into the child's
      // first command, so the provider sees one user message carrying both.
      testEnvironment.model.scriptTurn((request) => {
        expect(request.lastUserText).toContain(prompt);
        expect(request.lastUserText).toContain(childPrompt);
        return [chatCompletionsText(childReply)];
      });
      const childCursor = fixture.client.markEvents();
      const child = await fixture.client.runChat(scriptedOpenCodeRunRequest({
        chatId: forkChatId,
        command: childPrompt,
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
      expect(assistantContents(fork.messages)).toEqual([childReply]);
      const materialized = await waitForPersistedNativeSession({
        directories: fixture.dirs,
        chatId: forkChatId,
        agentId: 'opencode',
      });
      expect(typeof materialized.agentSessionId).toBe('string');
      testEnvironment.model.assertSettled();
    }, withScriptedOpenCode());
  }, 120_000);

  test('forks a never-run chat as an unmaterialized child that starts fresh', async () => {
    const testEnvironment = requireEnvironment();
    const sourceChatId = String(Date.now() * 1_000 + 901);
    const childPrompt = marker('EMPTY_CHILD_PROMPT');
    const childReply = marker('EMPTY_CHILD_REPLY');

    await withIntegrationFixture('opencode-fork-empty', async (fixture) => {
      await restartWithSeededChat(fixture, sourceChatId, {
        agentId: 'opencode', model: OPENCODE_TEST_MODEL, permissionMode: 'bypassPermissions',
      });
      const forkChatId = fixture.newChatId();
      await fixture.client.forkChat({ sourceChatId, chatId: forkChatId });
      expect((await fixture.client.getMessages(forkChatId)).messages).toEqual([]);

      testEnvironment.model.scriptTurn((request) => {
        expect(request.lastUserText).toBe(childPrompt);
        expect(request.userTexts).toEqual([childPrompt]);
        return [chatCompletionsText(childReply)];
      });
      const childCursor = fixture.client.markEvents();
      const child = await fixture.client.runChat(scriptedOpenCodeRunRequest({
        chatId: forkChatId,
        command: childPrompt,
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
      expect(assistantContents(fork.messages)).toEqual([childReply]);
      const materialized = await waitForPersistedNativeSession({
        directories: fixture.dirs,
        chatId: forkChatId,
        agentId: 'opencode',
      });
      expect(typeof materialized.agentSessionId).toBe('string');
      testEnvironment.model.assertSettled();
    }, withScriptedOpenCode());
  }, 120_000);

  test('forks immediately after the first turn settles and reforks the child', async () => {
    const testEnvironment = requireEnvironment();
    const prompt = marker('SETTLED_PROMPT');
    const reply = marker('SETTLED_REPLY');
    const reforkPrompt = marker('REFORK_PROMPT');
    const reforkReply = marker('REFORK_REPLY');
    testEnvironment.model.scriptTurn([chatCompletionsText(reply)]);

    await withIntegrationFixture('opencode-fork-settled', async (fixture) => {
      const sourceChatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId: sourceChatId,
        projectPath: fixture.dirs.project,
        command: prompt,
      }));
      await waitForVisibleResponse({
        fixture,
        chatId: sourceChatId,
        turnId: turn.turnId,
        marker: reply,
        afterIndex: cursor,
      });
      const sourceNative = await openCodeNativeSession(fixture, sourceChatId);
      expect(readOpenCodeSessionRows(sourceNative).messages.length).toBeGreaterThan(0);

      const forkChatId = fixture.newChatId();
      await fixture.client.forkChat({ sourceChatId, chatId: forkChatId });
      const fork = await fixture.client.getMessages(forkChatId);
      expect(userContents(fork.messages)).toEqual([prompt]);
      expect(assistantContents(fork.messages)).toEqual([reply]);

      const reforkChatId = fixture.newChatId();
      await fixture.client.forkChat({ sourceChatId: forkChatId, chatId: reforkChatId });
      const reforkSeed = await fixture.client.getMessages(reforkChatId);
      expect(userContents(reforkSeed.messages)).toEqual([prompt]);
      expect(assistantContents(reforkSeed.messages)).toEqual([reply]);

      testEnvironment.model.scriptTurn((request) => {
        expect(request.userTexts).toEqual([prompt, reforkPrompt]);
        return [chatCompletionsText(reforkReply)];
      });
      const reforkCursor = fixture.client.markEvents();
      const reforkTurn = await fixture.client.runChat(scriptedOpenCodeRunRequest({
        chatId: reforkChatId,
        command: reforkPrompt,
      }));
      await waitForVisibleResponse({
        fixture,
        chatId: reforkChatId,
        turnId: reforkTurn.turnId,
        marker: reforkReply,
        afterIndex: reforkCursor,
      });
      expect(userContents((await fixture.client.getMessages(sourceChatId)).messages))
        .toEqual([prompt]);
      testEnvironment.model.assertSettled();
    }, withScriptedOpenCode());
  }, 120_000);

  for (const backend of BULK_BACKENDS) {
    test(`[TLV5-A15-OPENCODE-SCRIPTED-01] controller crash before fork registration leaves only a native orphan (${backend})`, async () => {
      const testEnvironment = requireEnvironment();
      const prompt = 'Synthetic fork crash source';
      const reply = 'Synthetic fork crash answer';
      testEnvironment.model.scriptTurn([chatCompletionsText(reply)]);
      let proxy: Awaited<ReturnType<typeof tcpLinkProxy>> | undefined;
      try {
        await withIntegrationFixture(`opencode-fork-crash-${backend}`, async (fixture) => {
          const sourceChatId = fixture.newChatId();
          const targetChatId = fixture.newChatId();
          const afterIndex = fixture.client.markEvents();
          const turn = await fixture.client.startChat(scriptedOpenCodeStartRequest({
            chatId: sourceChatId, projectPath: fixture.executionDirs.project, command: prompt,
          }));
          await waitForVisibleResponse({ fixture, chatId: sourceChatId, turnId: turn.turnId, marker: reply, afterIndex });
          const before = await fixture.client.getMessages(sourceChatId);
          const native = await openCodeNativeSession(fixture, sourceChatId);
          const nativeCount = readOpenCodeSessionCount(native.databasePath);
          await waitForBulk(fixture);
          const connectionIds = proxy!.activeConnectionIds;
          expect(connectionIds).toHaveLength(2);
          const bulk = proxy!.capture(connectionIds[1]!);

          const ledgerRoot = join(fixture.dirs.workspace, 'transcript-ledgers');
          const targetLedger = join(ledgerRoot, targetChatId);
          expect(existsSync(targetLedger)).toBe(false);
          const entered = Promise.withResolvers<void>();
          const watcher = watch(ledgerRoot, (_event, name) => {
            if (name === targetChatId) entered.resolve();
          });
          const fork = { sourceChatId, chatId: targetChatId, clientRequestId: crypto.randomUUID() };
          // Native forking uses primary; reading the fork's seed requires bulk.
          bulk.hold();
          const pending = observePending(fixture.client.forkChat(fork));
          try {
            await withTimeout(Promise.race([
              entered.promise,
              pending.result.then(() => { throw new Error('Fork replied while bulk seed import was held.'); }),
            ]), 30_000, () => 'Controller did not open the unregistered target ledger');
            expect(pending.settled).toBe(false);
            expect(existsSync(targetLedger)).toBe(true);
            expect(readOpenCodeSessionCount(native.databasePath)).toBe(nativeCount + 1);
            await fixture.crashAndRestartGarcon({ preserveExecutorWorker: true, reusePort: true });
            expect(await rejectionOf(pending.result)).not.toBeInstanceOf(GarconApiError);
          } finally {
            watcher.close();
            bulk.restore();
          }

          expect(existsSync(targetLedger)).toBe(false);
          const absent = await rejectionOf(fixture.client.get(`/api/v1/chats/details?chatId=${targetChatId}`));
          expect(absent).toMatchObject({ status: 404 });
          const source = await fixture.client.getMessages(sourceChatId);
          expect(source.transcriptViewId).toBe(before.transcriptViewId);
          expect(source.messages).toEqual(before.messages);
          expect(readOpenCodeSessionCount(native.databasePath)).toBe(nativeCount + 1);

          await waitForBulk(fixture);
          await fixture.client.forkChat(fork);
          const child = await fixture.client.getMessages(targetChatId);
          expect(userContents(child.messages)).toEqual([prompt]);
          expect(assistantContents(child.messages)).toEqual([reply]);
          expect(readOpenCodeSessionCount(native.databasePath)).toBe(nativeCount + 2);
          testEnvironment.model.assertSettled();
        }, {
          ...withScriptedOpenCode(), executionBackend: backend,
          interceptExecutorConnection: async (url) => { proxy = await tcpLinkProxy(url); return proxy.url; },
        });
      } finally {
        await proxy?.close();
      }
    }, 120_000);
  }
});

function requireEnvironment(): ScriptedOpenCodeTestEnvironment {
  if (!environment) throw new Error('Scripted OpenCode environment was not initialized.');
  return environment;
}

function withScriptedOpenCode(): IntegrationFixtureOptions {
  const testEnvironment = requireEnvironment();
  return {
    resolveServerEnvironment: testEnvironment.resolveServerEnvironment,
    prepareWorkspace: (directories) => testEnvironment.prepareWorkspace(directories),
    afterGarconStop: testEnvironment.afterGarconStop,
    extraDiagnostics: testEnvironment.extraDiagnostics,
  };
}

function marker(label: string): string {
  return `${label}-${crypto.randomUUID()}`;
}
