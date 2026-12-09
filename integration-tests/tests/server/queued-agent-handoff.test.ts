import { describe, expect, test } from 'bun:test';
import { mkdir } from 'node:fs/promises';
import { join } from 'node:path';
import { effectiveExecutorId } from '../../../contract/executors.js';
import type { AgentRunFinishedMessage } from '../../../contract/ws-events.js';
import { expectedCarriedInput } from '../../support/carried-context.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { rejectionOf } from '../../support/promise-assertions.js';

describe('native queued agent handoff', () => {
  // Remote lanes start the chat on Local and queue the switch onto the worker executor.
  test.skipIf(process.env.GARCON_TEST_CONTROLLER !== 'rust')('runs a queued agent handoff after the turn ahead of it and later entries on its target', async () => {
    await withIntegrationFixture('queued-agent-handoff', async (fixture) => {
      const chatId = fixture.newChatId();
      const source = fixture.directAgents.openAi;
      const target = fixture.directAgents.anthropic;
      const { executorId } = fixture.client;
      if (executorId !== 'local') {
        await fixture.client.put(`/api/v1/api-provider-assignments?executorId=local&apiProviderId=${source.provider.providerId}`, {});
      }
      const held = fixture.fakeProviders.openAi.holdNext({ model: source.provider.model });
      await fixture.client.startChat({
        ...fixture.client.directStartRequest({ chatId, content: 'running-turn', projectPath: fixture.dirs.project, agent: source }),
        executorId: 'local',
      });
      await held.received;
      const sourceChat = (await fixture.client.listChats()).sessions.find((chat) => chat.id === chatId);
      if (!sourceChat) throw new Error('Source chat was not registered.');

      const sourceInput = { chatId, content: 'queued-on-source', clientMessageId: crypto.randomUUID() };
      const earlier = await fixture.client.enqueue({ ...sourceInput, clientRequestId: crypto.randomUUID() });
      expect(earlier.control.queue.entries[0]?.owner).toBeUndefined();
      const switchInput = {
        chatId,
        clientRequestId: crypto.randomUUID(),
        clientMessageId: crypto.randomUUID(),
        content: 'queued-switch',
        handoff: fixture.client.directHandoffRequest({
          agent: target,
          executorId,
          projectPath: fixture.executionDirs.project,
          expectedAgentOwnershipEpoch: sourceChat.agentOwnershipEpoch,
        }),
      };
      const malformed = await rejectionOf(fixture.client.enqueue({
        ...switchInput,
        handoff: { ...switchInput.handoff, target: { ...switchInput.handoff.target, model: '' } },
      }));
      expect(malformed).toMatchObject({ status: 400, body: { errorCode: 'VALIDATION_FAILED' } });
      const switchedEntry = await fixture.client.enqueue(switchInput);
      const trailing = await fixture.client.enqueueNew(chatId, 'queued-after-switch');
      const repeatedSwitch = await fixture.client.enqueue(switchInput);
      const repeatedSource = await fixture.client.enqueue({ ...sourceInput, clientRequestId: crypto.randomUUID() });
      expect(repeatedSwitch).toMatchObject({ entryId: switchedEntry.entryId, status: 'duplicate' });
      expect(repeatedSource).toMatchObject({ entryId: earlier.entryId, status: 'duplicate' });
      const blockedSteer = await rejectionOf(fixture.client.steerQueued({
        chatId, clientRequestId: crypto.randomUUID(), entryId: trailing.entryId,
        expectedRevision: 1, expectedReorderRevision: trailing.control.queue.reorderRevision,
      }));
      expect(blockedSteer).toMatchObject({ status: 409, body: { errorCode: 'OPERATION_UNSUPPORTED' } });
      const control = await fixture.client.getExecutionControl(chatId);
      expect(control.queue.entries.map((entry) => [entry.content, entry.owner?.agentId])).toEqual([
        ['queued-on-source', source.agentId],
        ['queued-switch', target.agentId],
        ['queued-after-switch', target.agentId],
      ]);
      expect((await fixture.client.getChatSnapshot(chatId)).control.queue.entries)
        .toEqual(control.queue.entries);

      held.releaseText('running-answer');
      await fixture.client.waitForEventCount(
        (message): message is AgentRunFinishedMessage => message.type === 'agent-run-finished' && message.chatId === chatId,
        4,
        'all queued turns finished',
      );

      expect(fixture.fakeProviders.openAi.requests().map((request) => request.lastUserText))
        .toEqual(['running-turn', 'queued-on-source']);
      const carriedSwitch = expectedCarriedInput(
        ['running-turn', 'running-answer', 'queued-on-source', 'echo:queued-on-source'],
        'queued-switch',
      );
      expect(fixture.fakeProviders.anthropic.requests().map((request) => request.lastUserText))
        .toEqual([carriedSwitch, 'queued-after-switch']);
      const switched = (await fixture.client.getChatSnapshot(chatId)).chat;
      expect(switched).toMatchObject({ agentId: target.agentId, projectPath: fixture.executionDirs.project });
      expect(effectiveExecutorId(switched.executorId)).toBe(executorId);
      expect((await fixture.client.getExecutionControl(chatId)).queue.entries).toEqual([]);
    }, { projectRoots: 'separate' });
  });

  test.skipIf(process.env.GARCON_TEST_CONTROLLER !== 'rust')('keeps a queued entry on its agent when the switching entry ahead of it is removed', async () => {
    await withIntegrationFixture('queued-agent-handoff-removal', async (fixture) => {
      const chatId = fixture.newChatId();
      const source = fixture.directAgents.openAi;
      const target = fixture.directAgents.anthropic;
      const held = fixture.fakeProviders.openAi.holdNext({ model: source.provider.model });
      await fixture.client.startDirectChat({
        chatId,
        content: 'running-turn',
        projectPath: fixture.dirs.project,
        agent: source,
      });
      await held.received;
      const sourceChat = (await fixture.client.listChats()).sessions.find((chat) => chat.id === chatId);
      if (!sourceChat) throw new Error('Source chat was not registered.');
      const switching = await fixture.client.enqueue({
        chatId,
        clientRequestId: crypto.randomUUID(),
        content: 'removed-switch',
        handoff: fixture.client.directHandoffRequest({
          agent: target,
          expectedAgentOwnershipEpoch: sourceChat.agentOwnershipEpoch,
        }),
      });
      await fixture.client.enqueueNew(chatId, 'written-for-target');
      await fixture.client.deleteQueued({ chatId, clientRequestId: crypto.randomUUID(), entryId: switching.entryId });

      held.releaseText('running-answer');
      await fixture.client.waitForEventCount(
        (message): message is AgentRunFinishedMessage => message.type === 'agent-run-finished' && message.chatId === chatId,
        2,
        'the remaining queued turn finished',
      );

      expect(fixture.fakeProviders.openAi.requests().map((request) => request.lastUserText)).toEqual(['running-turn']);
      expect(fixture.fakeProviders.anthropic.requests().map((request) => request.lastUserText)).toEqual([
        expectedCarriedInput(['running-turn', 'running-answer'], 'written-for-target'),
      ]);
      expect((await fixture.client.listChats()).sessions.find((chat) => chat.id === chatId))
        .toMatchObject({ agentId: target.agentId });
    });
  });

  test('deduplicates a handoff retry after the queue tail changes', async () => {
    await withIntegrationFixture('queued-agent-handoff-retry', async (fixture) => {
      const { client, directAgents, executionDirs, fakeProviders } = fixture;
      const chatId = fixture.newChatId();
      const held = fakeProviders.openAi.holdNext({ lastUserText: 'running-turn' });
      try {
        await client.startDirectChat({
          chatId, content: 'running-turn', projectPath: executionDirs.project, agent: directAgents.openAi,
        });
        await held.received;
        const { agentOwnershipEpoch: expectedAgentOwnershipEpoch } = (await client.getChatSnapshot(chatId)).chat;
        const followUp = {
          chatId, clientMessageId: crypto.randomUUID(), content: 'switch-to-target',
          handoff: client.directHandoffRequest({ agent: directAgents.anthropic, expectedAgentOwnershipEpoch }),
        };
        const accepted = await client.enqueue({ ...followUp, clientRequestId: crypto.randomUUID() });
        await client.enqueueNew(chatId, 'following-the-switch');
        const retry = await client.enqueue({ ...followUp, clientRequestId: crypto.randomUUID() });
        expect(retry).toMatchObject({ status: 'duplicate', entryId: accepted.entryId });
        const changed = await rejectionOf(client.enqueue({
          ...followUp,
          clientRequestId: crypto.randomUUID(),
          handoff: client.directHandoffRequest({ agent: directAgents.openAi, expectedAgentOwnershipEpoch }),
        }));
        expect(changed).toMatchObject({ status: 409, body: { errorCode: 'IDEMPOTENCY_CONFLICT' } });
        expect((await client.getExecutionControl(chatId)).queue.entries.map(entry => entry.content))
          .toEqual(['switch-to-target', 'following-the-switch']);
      } finally {
        held.releaseText('running-answer');
      }
    });
  });

  test('keeps a return handoff in its chosen folder when the preceding switch is removed', async () => {
    await withIntegrationFixture('queued-agent-handoff-return-folder', async (fixture) => {
      const { client, directAgents, executionDirs, fakeProviders } = fixture;
      const chatId = fixture.newChatId();
      const projectPath = join(executionDirs.project, 'return-folder');
      await mkdir(projectPath);
      const held = fakeProviders.openAi.holdNext({ lastUserText: 'running-in-source-folder' });
      try {
        await client.startDirectChat({
          chatId, content: 'running-in-source-folder', projectPath: executionDirs.project, agent: directAgents.openAi,
        });
        await held.received;
        const { agentOwnershipEpoch: expectedAgentOwnershipEpoch } = (await client.getChatSnapshot(chatId)).chat;
        const enqueueHandoff = (content: string, target: Parameters<typeof client.directHandoffRequest>[0]) =>
          client.enqueue({ chatId, clientRequestId: crypto.randomUUID(), content, handoff: client.directHandoffRequest(target) });
        const switchAway = await enqueueHandoff('removed-switch', {
          agent: directAgents.anthropic, expectedAgentOwnershipEpoch,
        });
        await enqueueHandoff('written-for-return-folder', {
          agent: directAgents.openAi, projectPath, expectedAgentOwnershipEpoch,
        });
        await client.deleteQueued({ chatId, clientRequestId: crypto.randomUUID(), entryId: switchAway.entryId });
        const { queue } = await client.getExecutionControl(chatId);
        expect(queue.entries[0]?.owner?.projectPath).toBe(projectPath);
      } finally {
        held.releaseText('running-answer');
      }
      await client.waitForEventCount(
        (message): message is AgentRunFinishedMessage => message.type === 'agent-run-finished' && message.chatId === chatId,
        2,
        'the queued turn finished on the original integration in the new folder',
      );
      expect((await client.getChatSnapshot(chatId)).chat.projectPath).toBe(projectPath);
      expect(fakeProviders.openAi.requests().map((request) => request.lastUserText)).toEqual([
        'running-in-source-folder',
        expectedCarriedInput(['running-in-source-folder', 'running-answer'], 'written-for-return-folder'),
      ]);
      expect(fakeProviders.anthropic.requests()).toEqual([]);
    });
  });
});
