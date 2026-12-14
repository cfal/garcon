import { describe, expect, test } from 'bun:test';
import { mkdir, rename, symlink } from 'node:fs/promises';
import { join } from 'node:path';
import { effectiveExecutorId } from '../../../contract/executors.js';
import type { AgentRunFailedMessage, AgentRunFinishedMessage } from '../../../contract/ws-events.js';
import { expectedCarriedInput } from '../../support/carried-context.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import { remoteLaneBackends } from '../../support/execution-backend.js';
import { tcpLinkProxy } from '../../support/tcp-link-proxy.js';

describe('native queued agent handoff', () => {

  test('runs a queued agent handoff after the turn ahead of it and later entries on its target', async () => {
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

  test('keeps a queued entry on its agent when the switching entry ahead of it is removed', async () => {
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

  test('rejects a stale composer destination even when the durable owner epoch is unchanged', async () => {
    await withIntegrationFixture('queued-agent-handoff-stale-destination', async (fixture) => {
      const { client, directAgents, executionDirs, fakeProviders } = fixture;
      const chatId = fixture.newChatId();
      const held = fakeProviders.openAi.holdNext({ lastUserText: 'initial turn' });
      try {
        await client.startDirectChat({
          chatId, content: 'initial turn', projectPath: executionDirs.project, agent: directAgents.openAi,
        });
        await held.received;
        const source = (await client.getChatSnapshot(chatId)).chat;
        const switching = await client.enqueue({
          chatId, clientRequestId: crypto.randomUUID(), content: 'make the composer show the new owner',
          handoff: client.directHandoffRequest({
            agent: directAgents.anthropic, expectedAgentOwnershipEpoch: source.agentOwnershipEpoch,
          }),
        });
        const picked = switching.control.queue.entries[0]?.owner;
        if (!picked?.projectPath) throw new Error('Expected a pinned queue destination');
        await client.deleteQueued({ chatId, clientRequestId: crypto.randomUUID(), entryId: switching.entryId });
        const stale = {
          chatId, clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(),
          content: 'written only for the new owner',
          expectedAgentId: source.agentId, expectedAgentOwnershipEpoch: source.agentOwnershipEpoch,
          expectedQueueDestination: {
            agentId: picked.agentId, executorId: picked.executorId, projectPath: picked.projectPath,
            tailEntryId: switching.entryId,
          },
        };
        const denied = { status: 409, body: { errorCode: 'STALE_CHAT_OWNERSHIP' } };
        expect(await rejectionOf(client.enqueue(stale))).toMatchObject(denied);
        expect(await rejectionOf(client.enqueue(stale))).toMatchObject(denied);
        const after = await client.getChatSnapshot(chatId);
        expect(after.chat.agentOwnershipEpoch).toBe(source.agentOwnershipEpoch);
        expect(after.control.queue.entries).toEqual([]);
      } finally {
        held.releaseText('fixture cleanup');
      }
    });
  });

  test('rejects a stale composer tail with the same location but different pinned settings', async () => {
    await withIntegrationFixture('queued-agent-handoff-stale-settings', async (fixture) => {
      const { client, directAgents, executionDirs, fakeProviders } = fixture;
      const chatId = fixture.newChatId();
      const held = fakeProviders.openAi.holdNext({ lastUserText: 'initial turn' });
      try {
        await client.startDirectChat({
          chatId, content: 'initial turn', projectPath: executionDirs.project, agent: directAgents.openAi,
        });
        await held.received;
        const source = (await client.getChatSnapshot(chatId)).chat;
        const enqueue = (agent: typeof directAgents.anthropic, permissionMode: 'default' | 'manualBypass') => {
          const handoff = client.directHandoffRequest({ agent, expectedAgentOwnershipEpoch: source.agentOwnershipEpoch });
          return client.enqueue({
            chatId, clientRequestId: crypto.randomUUID(), content: 'switch to chosen settings',
            handoff: { ...handoff, target: { ...handoff.target, permissionMode } },
          });
        };
        const bypass = await enqueue(directAgents.anthropic, 'manualBypass');
        await enqueue(directAgents.openAi, 'default');
        const restricted = await enqueue(directAgents.anthropic, 'default');
        const picked = restricted.control.queue.entries.at(-1)?.owner;
        if (!picked?.projectPath) throw new Error('Expected a pinned queue destination');
        const stale = {
          chatId, clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(),
          content: 'written under default permissions',
          expectedAgentOwnershipEpoch: source.agentOwnershipEpoch,
          expectedQueueDestination: {
            agentId: picked.agentId, executorId: picked.executorId, projectPath: picked.projectPath,
            tailEntryId: restricted.entryId,
          },
        };
        const moved = await client.moveQueued({
          chatId, clientRequestId: crypto.randomUUID(), entryId: bypass.entryId,
          targetEntryId: restricted.entryId, placement: 'after',
          expectedReorderRevision: restricted.control.queue.reorderRevision,
          expectedSourceRevision: 1, expectedTargetRevision: 1,
        });
        expect(moved.control.queue.entries.at(-1)?.owner).toMatchObject({ ...picked, permissionMode: 'manualBypass' });
        expect(await rejectionOf(client.enqueue(stale))).toMatchObject({
          status: 409, body: { errorCode: 'STALE_CHAT_OWNERSHIP' },
        });
        const after = await client.getChatSnapshot(chatId);
        expect(after.chat.agentOwnershipEpoch).toBe(source.agentOwnershipEpoch);
        expect(after.control.queue.entries).toEqual(moved.control.queue.entries);
        const currentDestination = { ...stale.expectedQueueDestination, tailEntryId: bypass.entryId };
        for (let index = 0; index < 2; index += 1) {
          const queued = await client.enqueue({
            ...stale, clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(),
            content: 'written for the updated permissions', expectedQueueDestination: currentDestination,
          });
          expect(queued.control.queue.entries.at(-1)?.owner?.permissionMode).toBe('manualBypass');
        }
      } finally {
        held.releaseText('fixture cleanup');
      }
    });
  });

  test('pauses rather than runs with different pinned settings after a reorder', async () => {
    await withIntegrationFixture('queued-agent-handoff-settings', async (fixture) => {
      const { client, directAgents, executionDirs, fakeProviders } = fixture;
      const chatId = fixture.newChatId();
      const held = fakeProviders.openAi.holdNext({ lastUserText: 'initial turn' });
      try {
        const first = await client.startDirectChat({
          chatId, content: 'initial turn', projectPath: executionDirs.project, agent: directAgents.openAi,
        });
        await held.received;
        const sourceEntry = await client.enqueueNew(chatId, 'source input before the switch');
        await client.pauseQueue(chatId);
        const { agentOwnershipEpoch: expectedAgentOwnershipEpoch } = (await client.getChatSnapshot(chatId)).chat;
        const enqueue = (content: string, agent: typeof directAgents.anthropic, permissionMode: 'default' | 'manualBypass') => {
          const handoff = client.directHandoffRequest({ agent, expectedAgentOwnershipEpoch });
          return client.enqueue({
            chatId, clientRequestId: crypto.randomUUID(), content,
            handoff: { ...handoff, target: { ...handoff.target, permissionMode } },
          });
        };
        const firstSwitch = await enqueue('first destination settings', directAgents.anthropic, 'default');
        const intermediate = await enqueue('intermediate destination', directAgents.openAi, 'default');
        const sameDestination = await enqueue('must not run with the first settings', directAgents.anthropic, 'manualBypass');
        const moved = await client.moveQueued({
          chatId, clientRequestId: crypto.randomUUID(), entryId: intermediate.entryId,
          targetEntryId: sameDestination.entryId, placement: 'after',
          expectedReorderRevision: sameDestination.control.queue.reorderRevision,
          expectedSourceRevision: 1, expectedTargetRevision: 1,
        });
        expect(moved.control.queue.entries.map(entry => entry.id)).toEqual([
          sourceEntry.entryId, firstSwitch.entryId, sameDestination.entryId, intermediate.entryId,
        ]);
        const pause = moved.control.queue.pause;
        if (!pause) throw new Error('Expected a manually paused queue');
        held.releaseText('initial answer');
        await client.waitForTurnTerminal(chatId, first.turnId);
        const cursor = client.markEvents();
        await client.resumeQueue(chatId, pause.id);
        await client.waitForEvent(
          (event): event is AgentRunFailedMessage => event.type === 'agent-run-failed' && event.chatId === chatId,
          'same-destination settings conflict', { afterIndex: cursor },
        );
        const after = await client.getChatSnapshot(chatId);
        expect(after.chat).toMatchObject({ agentId: directAgents.anthropic.agentId, permissionMode: 'default', activityStatus: 'error' });
        expect(after.control.queue.pause).toMatchObject({ kind: 'queued-turn-failed', entryId: sameDestination.entryId });
        expect(after.control.queue.entries[0]?.owner?.permissionMode).toBe('manualBypass');
        expect(fakeProviders.anthropic.requests()).toHaveLength(1);
      } finally {
        held.releaseText('fixture cleanup');
      }
    });
  });

  test.skipIf(process.platform === 'win32')('keeps the queue unchanged when a move would require returning to a literal agent', async () => {
    await withIntegrationFixture('queued-agent-handoff-literal-order', async (fixture) => {
      const { client, directAgents, executionDirs } = fixture;
      const chatId = fixture.newChatId();
      const release = join(executionDirs.project, 'release-literal-turn');
      const command = 'i=0; while [ ! -f release-literal-turn ] && [ "$i" -lt 300 ]; do i=$((i+1)); sleep 0.1; done';
      const first = await client.startChat({
        chatId, projectPath: executionDirs.project, command,
        agentId: 'shell', model: 'sh', permissionMode: 'default', thinkingMode: 'none',
        agentSettings: { ownerId: 'shell', schemaVersion: 1, values: {} },
        origin: 'interactive', clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(),
      });
      try {
        const literal = await client.enqueueNew(chatId, 'Still a literal note');
        const { agentOwnershipEpoch: expectedAgentOwnershipEpoch } = (await client.getChatSnapshot(chatId)).chat;
        const switching = await client.enqueue({
          chatId, clientRequestId: crypto.randomUUID(), content: 'Switch to a conversation',
          handoff: client.directHandoffRequest({ agent: directAgents.openAi, expectedAgentOwnershipEpoch }),
        });
        const before = (await client.getExecutionControl(chatId)).queue;
        expect(before.entries.map(entry => entry.owner?.agentId)).toEqual(['shell', directAgents.openAi.agentId]);
        const move = {
          chatId, clientRequestId: crypto.randomUUID(), entryId: switching.entryId, targetEntryId: literal.entryId,
          placement: 'before' as const, expectedReorderRevision: before.reorderRevision,
          expectedSourceRevision: 1, expectedTargetRevision: 1,
        };
        const denied = { status: 409, body: { errorCode: 'OPERATION_UNSUPPORTED' } };
        expect(await rejectionOf(client.moveQueued(move))).toMatchObject(denied);
        expect(await rejectionOf(client.moveQueued(move))).toMatchObject(denied);
        expect((await client.getExecutionControl(chatId)).queue).toEqual(before);
      } finally {
        await Bun.write(release, '');
        await client.waitForTurnTerminal(chatId, first.turnId);
      }
    });
  });

  test.skipIf(process.platform === 'win32')('pauses without moving ownership or running when a pinned folder resolves elsewhere', async () => {
    await withIntegrationFixture('queued-agent-handoff-drift', async (fixture) => {
      const { client, directAgents, executionDirs, fakeProviders } = fixture;
      const chatId = fixture.newChatId();
      const pinned = join(executionDirs.project, 'pinned');
      const relocated = join(executionDirs.project, 'relocated');
      await mkdir(pinned);
      const held = fakeProviders.openAi.holdNext({ lastUserText: 'held-before-folder-drift' });
      const cursor = client.markEvents();
      try {
        await client.startDirectChat({
          chatId, content: 'held-before-folder-drift', projectPath: executionDirs.project, agent: directAgents.openAi,
        });
        await held.received;
        const source = (await client.getChatSnapshot(chatId)).chat;
        const queued = await client.enqueue({
          chatId, clientRequestId: crypto.randomUUID(), content: 'only-in-pinned-folder',
          handoff: client.directHandoffRequest({
            agent: directAgents.anthropic, projectPath: pinned,
            expectedAgentOwnershipEpoch: source.agentOwnershipEpoch,
          }),
        });
        expect(queued.control.queue.entries[0]?.owner?.projectPath).toBe(pinned);
        await rename(pinned, relocated);
        await symlink(relocated, pinned, 'dir');
        held.releaseText('successful preceding turn');

        await client.waitForEvent(
          (event): event is AgentRunFailedMessage => event.type === 'agent-run-failed' && event.chatId === chatId,
          'handoff failed before dispatch', { afterIndex: cursor },
        );
        const snapshot = await client.getChatSnapshot(chatId);
        expect(snapshot.chat).toMatchObject({
          agentId: source.agentId, agentOwnershipEpoch: source.agentOwnershipEpoch,
          projectPath: source.projectPath, activityStatus: 'error',
        });
        expect(snapshot.control.queue.pause).toMatchObject({ kind: 'queued-turn-failed', entryId: queued.entryId });
        expect(snapshot.control.queue.entries[0]?.id).toBe(queued.entryId);
        expect(fakeProviders.anthropic.requests()).toEqual([]);
      } finally {
        held.releaseText('fixture cleanup');
      }
    });
  });

  test.skipIf(process.platform === 'win32')('checks the pinned folder again for the follow-up on the new owner', async () => {
    await withIntegrationFixture('queued-handoff-follow-up-drift', async (fixture) => {
      const { client, directAgents, executionDirs, fakeProviders } = fixture;
      const chatId = fixture.newChatId();
      const pinned = join(executionDirs.project, 'pinned');
      const relocated = join(executionDirs.project, 'relocated');
      await mkdir(pinned);
      const first = fakeProviders.openAi.holdNext({ lastUserText: 'before switch' });
      const second = fakeProviders.anthropic.holdNext({ model: directAgents.anthropic.provider.model });
      try {
        await client.startDirectChat({
          chatId, content: 'before switch', projectPath: executionDirs.project, agent: directAgents.openAi,
        });
        await first.received;
        const source = (await client.getChatSnapshot(chatId)).chat;
        await client.enqueue({
          chatId, clientRequestId: crypto.randomUUID(), content: 'in pinned folder',
          handoff: client.directHandoffRequest({
            agent: directAgents.anthropic, projectPath: pinned,
            expectedAgentOwnershipEpoch: source.agentOwnershipEpoch,
          }),
        });
        const follow = await client.enqueueNew(chatId, 'never in the relocated folder');
        first.releaseText('ready to switch');
        await second.received;
        expect((await client.getChatSnapshot(chatId)).chat.projectPath).toBe(pinned);
        await rename(pinned, relocated);
        await symlink(relocated, pinned, 'dir');
        const cursor = client.markEvents();
        second.releaseText('finished in the original folder');
        await client.waitForEvent(
          (event): event is AgentRunFailedMessage => event.type === 'agent-run-failed' && event.chatId === chatId,
          'follow-up refused before dispatch', { afterIndex: cursor },
        );
        const { queue } = await client.getExecutionControl(chatId);
        expect(queue.pause).toMatchObject({ kind: 'queued-turn-failed', entryId: follow.entryId });
        expect(queue.entries[0]?.id).toBe(follow.entryId);
        expect(fakeProviders.anthropic.requests()).toHaveLength(1);
      } finally {
        first.releaseText('fixture cleanup');
        second.releaseText('fixture cleanup');
      }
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

for (const executionBackend of remoteLaneBackends()) {
  for (const edit of ['delete', 'move', 'disable'] as const) {
    test(`reevaluates an offline queued handoff after ${edit} (${executionBackend})`, async () => {
      let proxy: Awaited<ReturnType<typeof tcpLinkProxy>> | undefined;
      try {
        await withIntegrationFixture(`queued-handoff-offline-${edit}`, async (fixture) => {
          const { client, dirs, executionDirs, directAgents, fakeProviders } = fixture;
          const chatId = fixture.newChatId();
          const executorId = client.executorId;
          const source = directAgents.openAi;
          await client.put(`/api/v1/api-provider-assignments?executorId=local&apiProviderId=${source.provider.providerId}`, {});
          const held = fakeProviders.openAi.holdNext({ lastUserText: 'hold Local until the worker disconnects' });
          try {
            const started = await client.startDirectChat({
              chatId, executorId: 'local', agent: source, projectPath: dirs.project,
              content: 'hold Local until the worker disconnects',
            });
            await held.received;
            const { agentOwnershipEpoch: expectedAgentOwnershipEpoch } = (await client.getChatSnapshot(chatId)).chat;
            const switchTo = (agent: typeof source, targetExecutor: string, projectPath: string, content: string) =>
              client.enqueue({
                chatId, clientRequestId: crypto.randomUUID(), content,
                handoff: client.directHandoffRequest({
                  agent, executorId: targetExecutor, projectPath, expectedAgentOwnershipEpoch,
                }),
              });
            const offline = await switchTo(directAgents.anthropic, executorId, executionDirs.project, 'must wait for the worker');
            const healthy = edit === 'disable' ? null : await switchTo(source, 'local', dirs.project, 'healthy replacement');
            const cursor = client.markEvents();
            if (!proxy) throw new Error('Expected a remote executor connection');
            const refused = proxy.refuseConnections();
            proxy.disconnect();
            await refused;
            held.releaseText('first Local answer');
            await client.waitForTurnTerminal(chatId, started.turnId);
            const waitLog = `Waiting for executor ${executorId} before dispatching ${chatId}/${offline.entryId}`;
            const deadline = performance.now() + 20_000;
            while (!fixture.garcon.logs.some(line => line.includes(waitLog)) && performance.now() < deadline) {
              await Bun.sleep(10);
            }
            expect(fixture.garcon.logs.some(line => line.includes(waitLog))).toBe(true);
            expect((await client.getExecutionControl(chatId)).queue.pause).toBeNull();
            if (!healthy) {
              const text = await client.enqueueNew(chatId, 'offline follow-up');
              const image = await client.enqueue({
                chatId, clientRequestId: crypto.randomUUID(), content: 'offline attachment',
                images: [{ name: 'pixel.png', mimeType: 'image/png', data: 'data:image/png;base64,iVBORw0KGgo=' }],
              });
              expect(image.control.queue.entries.map(entry => entry.id)).toEqual([offline.entryId, text.entryId, image.entryId]);
              expect(image.control.queue.entries.at(-1)?.attachments).toEqual([{ name: 'pixel.png', mimeType: 'image/png' }]);
              await client.patch(`/api/v1/executors/${executorId}`, { enabled: false });
              await client.waitForEvent(
                (event): event is AgentRunFailedMessage => event.type === 'agent-run-failed' && event.chatId === chatId,
                'disabled executor paused the waiting handoff', { afterIndex: cursor },
              );
              const { queue } = await client.getExecutionControl(chatId);
              expect(queue.pause).toMatchObject({ kind: 'queued-turn-failed', entryId: offline.entryId });
              expect(queue.entries).toHaveLength(3);
              expect(fakeProviders.anthropic.requests()).toEqual([]);
              return;
            }
            if (edit === 'delete') {
              await client.deleteQueued({ chatId, clientRequestId: crypto.randomUUID(), entryId: offline.entryId });
            } else {
              await client.moveQueued({
                chatId, clientRequestId: crypto.randomUUID(), entryId: healthy.entryId,
                targetEntryId: offline.entryId, placement: 'before',
                expectedReorderRevision: healthy.control.queue.reorderRevision,
                expectedSourceRevision: 1, expectedTargetRevision: 1,
              });
            }
            await client.waitForEventCount(
              (event): event is AgentRunFinishedMessage => event.type === 'agent-run-finished' && event.chatId === chatId,
              2, 'healthy work finished while the worker stayed disconnected', { afterIndex: cursor },
            );
            expect(fakeProviders.openAi.requests().map(request => request.lastUserText)).toEqual([
              'hold Local until the worker disconnects', 'healthy replacement',
            ]);
            expect(fakeProviders.anthropic.requests()).toEqual([]);
            expect((await client.getExecutionControl(chatId)).queue.entries.map(entry => entry.id)).toEqual(
              edit === 'move' ? [offline.entryId] : [],
            );
          } finally {
            held.releaseText('fixture cleanup');
          }
        }, {
          executionBackend,
          projectRoots: 'separate',
          controllerEnvironment: { GARCON_LOG_LEVEL: 'debug' },
          interceptExecutorConnection: async url => { proxy = await tcpLinkProxy(url); return proxy.url; },
        });
      } finally {
        await proxy?.close();
      }
    }, 60_000);
  }
}
