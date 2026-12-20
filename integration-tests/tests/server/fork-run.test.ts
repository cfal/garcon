import { describe, expect, test } from 'bun:test';
import { writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import type { ForkSourceExpectation } from '../../../contract/chat-command-contracts.js';
import type { ChatMessagesMessage } from '../../../contract/ws-events.js';
import {
  assistantContents,
  countUserContent,
  userContents,
} from '../../support/chat-assertions.js';
import { expectedCarriedInput } from '../../support/carried-context.js';
import { claudeText, claudeToolUse } from '../../support/fake-claude-model.js';
import { restartWithImportedChat } from '../../support/persisted-chat.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import { startScriptedClaudeTestEnvironment } from '../../support/scripted-claude.js';
import { GarconApiError } from '../../support/garcon-client.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';

describe('fork-run lifecycle', () => {
  test('rejects missing source expectations and bypass overrides before copying or dispatching', async () => {
    await withIntegrationFixture('fork-run-source-required', async (fixture) => {
      const { client } = fixture;
      const sourceChatId = fixture.newChatId();
      const source = await client.startDirectChat({
        chatId: sourceChatId, content: 'Synthetic source', projectPath: fixture.executionDirs.project,
        agent: fixture.directAgents.openAi,
      });
      await client.waitForTurnTerminal(sourceChatId, source.turnId);
      const expectedSource = await client.captureForkSource(sourceChatId);
      expect(expectedSource.permissionMode).toBe('default');
      const requests = fixture.fakeProviders.openAi.requests().length;
      for (const fields of [
        {},
        { permissionMode: 'bypassPermissions' },
        { expectedSource, permissionMode: 'bypassPermissions' },
      ]) {
        const chatId = fixture.newChatId();
        expect(await rejectionOf(client.post('/api/v1/chats/fork-run', {
          sourceChatId, chatId, command: 'Must never dispatch', allowHandoffFork: true,
          clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(), ...fields,
        }))).toMatchObject({ status: 400, body: { errorCode: 'VALIDATION_FAILED' } });
        expect((await client.listChats()).sessions.map(chat => chat.id)).toEqual([sourceChatId]);
        expect(fixture.fakeProviders.openAi.requests()).toHaveLength(requests);
      }
    });
  });

  test('captures a child fork-run while its parent turn is still running', async () => {
    await withIntegrationFixture('fork-run-settlement', async (fixture) => {
      const sourceChatId = fixture.newChatId();
      const source = await fixture.client.startDirectChat({
        chatId: sourceChatId,
        content: 'fork-race-source',
        projectPath: fixture.dirs.project,
        agent: fixture.directAgents.openAi,
      });
      await fixture.client.waitForTurnTerminal(sourceChatId, source.turnId);

      const parentChatId = fixture.newChatId();
      const parentInput = expectedCarriedInput([
        'fork-race-source',
        'echo:fork-race-source',
      ], 'fork-race-parent');
      const heldParent = fixture.fakeProviders.openAi.holdNext({
        lastUserText: parentInput,
      });
      const parent = await fixture.client.forkRunChat({
        sourceChatId,
        chatId: parentChatId,
        command: 'fork-race-parent',
        clientRequestId: crypto.randomUUID(),
        clientMessageId: crypto.randomUUID(),
        expectedSource: await fixture.client.captureForkSource(sourceChatId),
      });
      await heldParent.received;

      const childChatId = fixture.newChatId();
      const childRequest = {
        sourceChatId: parentChatId,
        chatId: childChatId,
        command: 'fork-race-child',
        clientRequestId: crypto.randomUUID(),
        clientMessageId: crypto.randomUUID(),
        expectedSource: await fixture.client.captureForkSource(parentChatId),
      };
      const child = await fixture.client.forkRunChat(childRequest);
      await fixture.client.waitForTurnTerminal(childChatId, child.turnId);

      const composedPrompt = 'fork-race-parent\n\nfork-race-child';
      const childInput = expectedCarriedInput([
        'fork-race-source',
        'echo:fork-race-source',
      ], composedPrompt);
      const childProviderRequest = fixture.fakeProviders.openAi.requests().find(
        (request) => request.lastUserText === childInput,
      );
      expect(childProviderRequest?.body.messages).toEqual([
        { role: 'user', content: childInput },
      ]);

      heldParent.releaseText('echo:fork-race-parent');
      await fixture.client.waitForTurnTerminal(parentChatId, parent.turnId);
      expect(assistantContents((await fixture.client.getMessages(childChatId)).messages))
        .not.toContain('echo:fork-race-parent');
    });
  });

  test('atomically forks provider context, runs once, and survives restart', async () => {
    await withIntegrationFixture('fork-run-atomic', async (fixture) => {
      const sourceChatId = fixture.newChatId();
      const first = await fixture.client.startDirectChat({
        chatId: sourceChatId,
        content: 'fork-source-first',
        projectPath: fixture.dirs.project,
        agent: fixture.directAgents.openAi,
      });
      await fixture.client.waitForTurnTerminal(sourceChatId, first.turnId);
      const second = await fixture.client.runDirectChat({
        chatId: sourceChatId,
        content: 'fork-source-second',
        agent: fixture.directAgents.openAi,
      });
      await fixture.client.waitForTurnTerminal(sourceChatId, second.turnId);
      const sourceAnchor = await fixture.client.getMessages(sourceChatId);

      const targetChatId = fixture.newChatId();
      const clientRequestId = crypto.randomUUID();
      const clientMessageId = crypto.randomUUID();
      const request = {
        sourceChatId,
        chatId: targetChatId,
        command: 'fork-target-new',
        clientRequestId,
        clientMessageId,
        expectedSource: await fixture.client.captureForkSource(sourceChatId),
      };
      const targetInput = expectedCarriedInput([
        'fork-source-first',
        'echo:fork-source-first',
        'fork-source-second',
        'echo:fork-source-second',
      ], 'fork-target-new');
      const held = fixture.fakeProviders.openAi.holdNext({ lastUserText: targetInput });
      const cursor = fixture.client.markEvents();
      const accepted = await fixture.client.forkRunChat(request);
      expect(accepted).toMatchObject({
        status: 'accepted',
        commandType: 'fork-run',
        clientRequestId,
        chatId: targetChatId,
        chat: {
          id: targetChatId,
          parentChatId: null,
          lineage: {
            sourceChatId,
            kind: 'fork',
            transcriptViewId: sourceAnchor.transcriptViewId,
            ordinal: sourceAnchor.lastOrdinal,
          },
        },
      });
      expect(accepted.turnId).toBeString();

      const duplicate = await fixture.client.forkRunChat(request);
      expect(duplicate).toMatchObject({
        status: 'duplicate',
        clientRequestId,
        chatId: targetChatId,
        turnId: accepted.turnId,
        chat: { id: targetChatId },
      });
      let conflict: unknown;
      try {
        await fixture.client.forkRunChat({ ...request, command: 'fork-target-conflict' });
      } catch (error) {
        conflict = error;
      }
      expect(conflict).toBeInstanceOf(GarconApiError);
      expect(conflict).toMatchObject({
        status: 409,
        body: { errorCode: 'IDEMPOTENCY_CONFLICT' },
      });

      const providerRequest = await held.received;
      expect(providerRequest.body.messages).toEqual([
        { role: 'user', content: targetInput },
      ]);
      held.releaseText('echo:fork-target-new');
      const terminal = await fixture.client.waitForTurnTerminal(targetChatId, accepted.turnId, {
        afterIndex: cursor,
      });
      expect(terminal).toMatchObject({
        type: 'agent-run-finished',
        chatId: targetChatId,
        turnId: accepted.turnId,
        clientRequestId,
      });

      const targetUserEvent = fixture.client.eventsSince(cursor).find(
        (event): event is ChatMessagesMessage =>
          event.type === 'chat-messages'
          && event.chatId === targetChatId
          && event.messages.some((entry) =>
            entry.message.type === 'user-message'
            && entry.message.content === 'fork-target-new'
            && entry.message.metadata?.clientMessageId === clientMessageId),
      );
      expect(targetUserEvent).toBeDefined();
      const targetEventUser = targetUserEvent?.messages.find((entry) =>
        entry.message.type === 'user-message'
        && entry.message.content === 'fork-target-new');
      expect(targetEventUser?.message.type === 'user-message'
        ? targetEventUser.message.metadata
        : null).toMatchObject({
        clientMessageId,
      });
      const source = await fixture.client.getMessages(sourceChatId);
      const target = await fixture.client.getMessages(targetChatId);
      expect(userContents(source.messages)).toEqual(['fork-source-first', 'fork-source-second']);
      expect(assistantContents(source.messages)).toEqual([
        'echo:fork-source-first',
        'echo:fork-source-second',
      ]);
      expect(userContents(target.messages)).toEqual([
        'fork-source-first',
        'fork-source-second',
        'fork-target-new',
      ]);
      expect(assistantContents(target.messages)).toEqual([
        'echo:fork-source-first',
        'echo:fork-source-second',
        'echo:fork-target-new',
      ]);
      expect(countUserContent(target.messages, 'fork-target-new')).toBe(1);
      const finalTargetUser = target.messages.find((entry) =>
        entry.message.type === 'user-message'
        && entry.message.content === 'fork-target-new');
      expect(finalTargetUser?.message.type === 'user-message'
        ? finalTargetUser.message.metadata
        : null).toMatchObject({
        clientMessageId,
      });
      expect(target.resendCandidates).toEqual([]);
      expect(fixture.fakeProviders.openAi.requests().filter((entry) =>
        entry.lastUserText === targetInput)).toHaveLength(1);

      await fixture.restartGarcon();
      const restartedChats = (await fixture.client.listChats()).sessions;
      expect(restartedChats.map((chat) => chat.id).sort()).toEqual(
        [sourceChatId, targetChatId].sort(),
      );
      expect(restartedChats.find((chat) => chat.id === targetChatId)?.lineage)
        .toEqual(accepted.chat.lineage);
      expect(userContents((await fixture.client.getMessages(sourceChatId)).messages)).toEqual(
        ['fork-source-first', 'fork-source-second'],
      );
      expect(userContents((await fixture.client.getMessages(targetChatId)).messages)).toEqual(
        ['fork-source-first', 'fork-source-second', 'fork-target-new'],
      );
    });
  });
});

test.each(['default', 'bypassPermissions'] as const)(
  'prompted fork refuses permission drift and inherits %s on the first fallback turn',
  async (permissionMode) => {
    const environment = await startScriptedClaudeTestEnvironment();
    try {
      await withIntegrationFixture(`fork-run-${permissionMode}`, async (fixture) => {
        const sourceChatId = fixture.newChatId();
        const agentSessionId = crypto.randomUUID();
        const path = join(fixture.executionDirs.home, `${agentSessionId}.jsonl`);
        const rows = ['mode', 'queue-operation', 'last-prompt'];
        await writeFile(path, rows.map(type => JSON.stringify({ type, sessionId: agentSessionId })).join('\n') + '\n');
        await restartWithImportedChat(fixture, sourceChatId, {
          agentId: 'claude', model: 'haiku', permissionMode, thinkingMode: 'low', agentSessionId,
          nativeSession: { ownerId: 'claude', schemaVersion: 1, value: { path, agentSessionId } },
        });
        const { client } = fixture;
        const expectedSource = await client.captureForkSource(sourceChatId);
        expect(expectedSource).toMatchObject({ agentId: 'claude', model: 'haiku', permissionMode });
        const chatId = fixture.newChatId();
        const request = {
          sourceChatId, chatId, command: 'Synthetic child prompt', expectedSource,
          clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(),
        };
        const stale: ForkSourceExpectation = {
          ...expectedSource,
          permissionMode: permissionMode === 'default' ? 'bypassPermissions' : 'default',
        };
        expect(await rejectionOf(client.forkRunChat({
          ...request, clientRequestId: crypto.randomUUID(), expectedSource: stale, allowHandoffFork: true,
        }))).toMatchObject({ status: 409, body: { errorCode: 'STALE_TRANSCRIPT_VIEW' } });
        expect((await client.listChats()).sessions.map(entry => entry.id)).toEqual([sourceChatId]);
        expect(await rejectionOf(client.forkRunChat(request))).toMatchObject({
          status: 409, body: { errorCode: 'TRANSCRIPT_NOT_YET_PERSISTED' },
        });
        expect((await client.listChats()).sessions.map(entry => entry.id)).toEqual([sourceChatId]);

        const marker = '.synthetic-fork-write';
        const command = `touch ${marker}`;
        environment.model.scriptTurn([claudeToolUse('toolu_fork_write', 'Bash', { command })]);
        environment.model.scriptTurn([claudeText('Synthetic child reply')]);
        const cursor = client.markEvents();
        const confirmed = { ...request, allowHandoffFork: true };
        const accepted = await client.forkRunChat(confirmed);
        expect(accepted).toMatchObject({
          status: 'accepted', clientRequestId: request.clientRequestId,
          chat: { id: chatId, permissionMode, model: 'haiku', thinkingMode: 'low' },
        });
        if (permissionMode === 'default') {
          const permission = await client.waitForTransientPermission(chatId, row =>
            row.message.type === 'permission-request' && row.message.requestedTool.type === 'bash-tool-use'
            && row.message.requestedTool.command === command, { afterIndex: cursor, timeoutMs: 30_000 });
          if (permission.message.type !== 'permission-request') throw new Error('Missing fork permission');
          await client.sendPermissionDecision({
            chatId, clientRequestId: crypto.randomUUID(), allow: false, alwaysAllow: false,
            permissionOccurrenceId: permission.message.permissionOccurrenceId,
          });
        }
        expect(await client.waitForTurnTerminal(chatId, accepted.turnId, { afterIndex: cursor, timeoutMs: 45_000 }))
          .toMatchObject({ type: 'agent-run-finished' });
        expect(await Bun.file(join(fixture.executionDirs.project, marker)).exists())
          .toBe(permissionMode === 'bypassPermissions');
        expect((await client.getChatSnapshot(chatId)).chat.permissionMode).toBe(permissionMode);
        expect(await client.forkRunChat(confirmed)).toMatchObject({
          status: 'duplicate', chatId, turnId: accepted.turnId, clientRequestId: request.clientRequestId,
        });
        expect(await rejectionOf(client.forkRunChat({ ...confirmed, expectedSource: stale })))
          .toMatchObject({ status: 409, body: { errorCode: 'IDEMPOTENCY_CONFLICT' } });
        expect(countUserContent((await client.getMessages(chatId)).messages, request.command)).toBe(1);
        environment.model.assertSettled();
      }, { serverEnvironment: environment.serverEnvironment });
    } finally {
      environment.dispose();
    }
  },
  120_000,
);
