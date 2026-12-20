import { describe, expect, test } from 'bun:test';
import { mkdir, rename, rmdir, symlink } from 'node:fs/promises';
import { join } from 'node:path';
import { isRecord } from '../../../contract/json.js';
import { parsePermissionReview } from '../../../contract/permission-review.js';
import { GarconApiError } from '../../support/garcon-client.js';
import type { QueueEntryCreateCommandRequest } from '../../../contract/chat-command-contracts.js';
import { effectiveExecutorId } from '../../../contract/executors.js';
import type { AgentRunFailedMessage, AgentRunFinishedMessage, ChatExecutionControlUpdatedMessage } from '../../../contract/ws-events.js';
import { expectedCarriedInput } from '../../support/carried-context.js';
import { withIntegrationFixture, type IntegrationFixture } from '../../support/integration-fixture.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import { remoteLaneBackends, type ExecutionBackend } from '../../support/execution-backend.js';
import { controllerToWorkerDirection } from '../../support/executor-bulk-fixture.js';
import { tcpLinkProxy } from '../../support/tcp-link-proxy.js';

async function queueReview(
  client: IntegrationFixture['client'],
  request: Omit<QueueEntryCreateCommandRequest, 'transcriptViewId'>,
) {
  const refusal = await rejectionOf(client.enqueue(request));
  expect(refusal).toMatchObject({
    status: 409, body: { success: false, errorCode: 'PERMISSION_REVIEW_REQUIRED', retryable: false },
  });
  if (!(refusal instanceof GarconApiError && isRecord(refusal.body))) throw refusal;
  const review = parsePermissionReview(refusal.body.permissionReview);
  if (!review) throw new Error('Missing valid queue permission review');
  expect(review.supportedModes).toContain('manualBypass');
  expect(review.confirmation).toMatchObject({
    operation: 'queue', chatId: request.chatId, requestId: request.clientMessageId,
    agentOwnershipEpoch: request.handoff?.expectedAgentOwnershipEpoch,
    target: { agentId: request.handoff?.target.agentId, permissionMode: 'manualBypass' },
  });
  return review.confirmation;
}

async function expectControllerLog(fixture: IntegrationFixture, message: string, timeoutMs: number) {
  const found = () => fixture.garcon.logs.some(line => line.includes(message));
  const deadline = performance.now() + timeoutMs;
  while (!found() && performance.now() < deadline) await Bun.sleep(10);
  expect(found()).toBe(true);
}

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

  test('replays a reviewed queue handoff and rejects stale reviews and composer settings after a reorder', async () => {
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
        const switchRequest = (agent: typeof directAgents.anthropic, permissionMode: 'default' | 'manualBypass') => {
          const handoff = client.directHandoffRequest({ agent, expectedAgentOwnershipEpoch: source.agentOwnershipEpoch });
          return {
            chatId, clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(),
            content: 'switch to chosen settings',
            handoff: { ...handoff, target: { ...handoff.target, permissionMode } },
          };
        };
        const request = switchRequest(directAgents.anthropic, 'manualBypass');
        const confirmation = await queueReview(client, request);
        expect(confirmation.source).toMatchObject({ agentId: directAgents.openAi.agentId, permissionMode: 'default' });
        const mismatch = await rejectionOf(client.enqueue({
          ...request, permissionConfirmation: { ...confirmation, requestId: request.clientRequestId },
        }));
        expect(mismatch).toMatchObject({ status: 409, body: { errorCode: 'STALE_CHAT_OWNERSHIP' } });
        expect(mismatch).not.toHaveProperty('body.permissionReview');
        expect((await client.getExecutionControl(chatId)).queue.entries).toHaveLength(0);
        const bypass = await client.enqueue({ ...request, permissionConfirmation: confirmation });
        expect(bypass.control.queue.entries[0]?.owner?.permissionMode).toBe('manualBypass');
        await client.enqueue(switchRequest(directAgents.openAi, 'default'));
        const restricted = await client.enqueue(switchRequest(directAgents.anthropic, 'default'));
        const replay = await client.enqueue(request);
        expect(replay).toMatchObject({ status: 'duplicate', entryId: bypass.entryId, clientRequestId: request.clientRequestId });
        expect((await client.getExecutionControl(chatId)).queue.entries).toEqual(restricted.control.queue.entries);
        const pending = switchRequest(directAgents.openAi, 'manualBypass');
        const prior = await queueReview(client, pending);
        expect(prior.source).toMatchObject({ agentId: directAgents.anthropic.agentId, permissionMode: 'default' });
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
        const changed = await rejectionOf(client.enqueue({ ...pending, permissionConfirmation: prior }));
        expect(changed).toMatchObject({ status: 409, body: { errorCode: 'STALE_CHAT_OWNERSHIP' } });
        expect(changed).not.toHaveProperty('body.permissionReview');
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
        const enqueue = async (content: string, agent: typeof directAgents.anthropic, permissionMode: 'default' | 'manualBypass') => {
          const handoff = client.directHandoffRequest({ agent, expectedAgentOwnershipEpoch });
          const request = {
            chatId, clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(), content,
            handoff: { ...handoff, target: { ...handoff.target, permissionMode } },
          };
          if (permissionMode === 'default') return client.enqueue(request);
          const permissionConfirmation = await queueReview(client, request);
          return client.enqueue({ ...request, permissionConfirmation });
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
      const command = 'i=0; while [ ! -f release-literal-turn ] && [ "$i" -lt 300 ]; do i=$((i+1)); sleep 0.1; done; mkdir next; cd next';
      const first = await client.startChat({
        chatId, projectPath: executionDirs.project, command,
        agentId: 'shell', model: 'sh', permissionMode: 'default', thinkingMode: 'none',
        agentSettings: { ownerId: 'shell', schemaVersion: 1, values: {} },
        origin: 'interactive', clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(),
      });
      try {
        const literal = await client.enqueueNew(chatId, 'printf ran > ran-here');
        const { agentOwnershipEpoch: expectedAgentOwnershipEpoch } = (await client.getChatSnapshot(chatId)).chat;
        const switching = await client.enqueue({
          chatId, clientRequestId: crypto.randomUUID(), content: 'Switch to a conversation',
          handoff: client.directHandoffRequest({ agent: directAgents.openAi, expectedAgentOwnershipEpoch }),
        });
        await client.pauseQueue(chatId);
        await Bun.write(release, '');
        await client.waitForTurnTerminal(chatId, first.turnId);
        const snapshot = await client.getChatSnapshot(chatId);
        expect(snapshot.chat.projectPath).toBe(join(executionDirs.project, 'next'));
        const before = snapshot.control.queue;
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
        if (!before.pause) throw new Error('Expected a manually paused queue');
        await client.resumeQueue(chatId, before.pause.id);
        await client.waitForEventCount(
          (event): event is AgentRunFinishedMessage => event.type === 'agent-run-finished' && event.chatId === chatId,
          3, 'literal command in the settled folder followed by the queued handoff',
        );
        expect(await Bun.file(join(executionDirs.project, 'next', 'ran-here')).text()).toBe('ran');
        expect((await client.getChatSnapshot(chatId)).chat.agentId).toBe(directAgents.openAi.agentId);
      } finally {
        await Bun.write(release, '');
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

  for (const duplicate of [true, false]) {
    test(`guards ownership before a queued handoff reuses a committed message ID with ${duplicate ? 'matching' : 'different'} content`, async () => {
      await withIntegrationFixture('queued-agent-handoff-committed-message', async (fixture) => {
        const { client, directAgents, executionDirs, fakeProviders } = fixture;
        const chatId = fixture.newChatId();
        const clientMessageId = crypto.randomUUID();
        const held = fakeProviders.openAi.holdNext({ lastUserText: 'original input' });
        try {
          const first = await client.startDirectChat({
            chatId, clientMessageId, content: 'original input', projectPath: executionDirs.project, agent: directAgents.openAi,
          });
          await held.received;
          const { agentOwnershipEpoch } = (await client.getChatSnapshot(chatId)).chat;
          const entry = await client.enqueue({
            chatId, clientMessageId, clientRequestId: crypto.randomUUID(),
            content: duplicate ? 'original input' : 'changed input',
            handoff: client.directHandoffRequest({
              agent: directAgents.anthropic, expectedAgentOwnershipEpoch: agentOwnershipEpoch,
            }),
          });
          const cursor = client.markEvents();
          held.releaseText('original response');
          await client.waitForTurnTerminal(chatId, first.turnId);
          await client.waitForEvent(
            (event): event is ChatExecutionControlUpdatedMessage =>
              event.type === 'chat-execution-control-updated' && event.chatId === chatId &&
              (event.control.queue.entries.length === 0 || event.control.queue.pause !== null),
            'settled message identity check', { afterIndex: cursor },
          );
          const snapshot = await client.getChatSnapshot(chatId);
          expect(snapshot.chat).toMatchObject({ agentId: directAgents.openAi.agentId, agentOwnershipEpoch });
          expect(fakeProviders.anthropic.requests()).toHaveLength(0);
          if (duplicate) {
            expect(snapshot.control.queue.entries).toEqual([]);
            expect(snapshot.control.queue.pause).toBeNull();
          } else {
            expect(snapshot.control.queue.pause).toMatchObject({ kind: 'queued-turn-failed', entryId: entry.entryId });
            expect(snapshot.control.queue.entries.map(item => item.id)).toEqual([entry.entryId]);
          }
        } finally {
          held.releaseText('fixture cleanup');
        }
      });
    });
  }

  test('resumes the queued turn once a decided handoff recovers from registry failure', async () => {
    await withIntegrationFixture('queued-agent-handoff-recovery', async (fixture) => {
      const { client, directAgents, executionDirs, fakeProviders, dirs } = fixture;
      const chatId = fixture.newChatId();
      const held = fakeProviders.openAi.holdNext({ lastUserText: 'before recovery' });
      try {
        const first = await client.startDirectChat({
          chatId, content: 'before recovery', projectPath: executionDirs.project, agent: directAgents.openAi,
        });
        await held.received;
        const { agentOwnershipEpoch } = (await client.getChatSnapshot(chatId)).chat;
        const entry = await client.enqueue({
          chatId, clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(), content: 'after recovery',
          handoff: client.directHandoffRequest({
            agent: directAgents.anthropic, expectedAgentOwnershipEpoch: agentOwnershipEpoch,
          }),
        });
        await client.pauseQueue(chatId);
        held.releaseText('first response');
        await client.waitForTurnTerminal(chatId, first.turnId);
        const { pause } = (await client.getExecutionControl(chatId)).queue;
        if (!pause) throw new Error('Expected a manually paused queue');
        const cursor = client.markEvents();
        const registry = join(dirs.workspace, 'chats.json');
        const saved = join(dirs.workspace, 'saved-chats.json');
        await rename(registry, saved);
        try {
          await mkdir(registry);
          await client.resumeQueue(chatId, pause.id);
          await expectControllerLog(fixture, 'HANDOFF_RECOVERY_FAILED', 15_000);
          expect(fakeProviders.anthropic.requests()).toHaveLength(0);
          expect((await client.getExecutionControl(chatId)).queue.entries.map(item => item.id)).toEqual([entry.entryId]);
        } finally {
          await rmdir(registry);
          await rename(saved, registry);
        }
        await client.waitForEvent(
          (event): event is AgentRunFinishedMessage => event.type === 'agent-run-finished' && event.chatId === chatId,
          'queued turn after ownership recovery', { afterIndex: cursor },
        );
        expect(fakeProviders.anthropic.requests()).toHaveLength(1);
        const after = await client.getChatSnapshot(chatId);
        expect(after.chat.agentId).toBe(directAgents.anthropic.agentId);
        expect(after.control.queue.entries).toEqual([]);
        expect(after.control.queue.pause).toBeNull();
      } finally {
        held.releaseText('fixture cleanup');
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

const remoteScenarios = [
  'delete', 'move', 'disable', 'reconnect',
  'disconnect during validation', 'quick reconnect during validation',
  'shutdown during validation', 'shutdown during admission',
] as const;

type RemoteScenario = typeof remoteScenarios[number];
type RemoteBackend = Exclude<ExecutionBackend, 'local'>;
type LinkProxy = Awaited<ReturnType<typeof tcpLinkProxy>>;

async function expectReconnectedDispatch(fixture: IntegrationFixture, proxy: LinkProxy, chatId: string, cursor: number) {
  const { client, fakeProviders, directAgents } = fixture;
  const { executorId } = client;
  proxy.acceptConnections();
  await client.waitForEventCount(
    (event): event is AgentRunFinishedMessage => event.type === 'agent-run-finished' && event.chatId === chatId,
    2, 'queued handoff ran on the reconnected worker', { afterIndex: cursor, timeoutMs: 30_000 },
  );
  expect(fakeProviders.anthropic.requests()).toHaveLength(1);
  const after = await client.getChatSnapshot(chatId);
  expect(after.chat).toMatchObject({ executorId, agentId: directAgents.anthropic.agentId });
  expect(after.control.queue.entries).toEqual([]);
}

async function expectDisabledExecutorPause(fixture: IntegrationFixture, chatId: string, entryId: string, cursor: number) {
  const { client, fakeProviders } = fixture;
  const { executorId } = client;
  const text = await client.enqueueNew(chatId, 'offline follow-up');
  const image = await client.enqueue({
    chatId, clientRequestId: crypto.randomUUID(), content: 'offline attachment',
    images: [{ name: 'pixel.png', mimeType: 'image/png', data: 'data:image/png;base64,iVBORw0KGgo=' }],
  });
  expect(image.control.queue.entries.map(entry => entry.id)).toEqual([entryId, text.entryId, image.entryId]);
  expect(image.control.queue.entries.at(-1)?.attachments).toEqual([{ name: 'pixel.png', mimeType: 'image/png' }]);
  await client.patch(`/api/v1/executors/${executorId}`, { enabled: false });
  await client.waitForEvent(
    (event): event is AgentRunFailedMessage => event.type === 'agent-run-failed' && event.chatId === chatId,
    'disabled executor paused the waiting handoff', { afterIndex: cursor },
  );
  const { queue } = await client.getExecutionControl(chatId);
  expect(queue.pause).toMatchObject({ kind: 'queued-turn-failed', entryId });
  expect(queue.entries).toHaveLength(3);
  expect(fakeProviders.anthropic.requests()).toEqual([]);
}

async function exerciseRemoteHandoff(
  fixture: IntegrationFixture,
  proxy: LinkProxy,
  executionBackend: RemoteBackend,
  edit: RemoteScenario,
) {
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
    const primary = proxy.capture(1);
    const holdValidationReply = () => {
      const direction = controllerToWorkerDirection(executionBackend);
      primary.hold(direction === 'toTarget' ? 'fromTarget' : 'toTarget');
      return primary.waitForBytes(direction, primary.received[direction] + 128);
    };
    const queueSwitch = () => switchTo(directAgents.anthropic, executorId, executionDirs.project, 'must wait for the worker');
    if (edit === 'shutdown during admission') {
      const requested = holdValidationReply();
      const rejected = rejectionOf(queueSwitch());
      await requested;
      const aborted = held.expectAbort();
      await client.close();
      await Promise.all([fixture.garcon.stop(), rejected, aborted]);
      expect(fixture.garcon.logs.some(line => line.includes('shutdown background phases timed out'))).toBe(false);
      return;
    }

    const offline = await queueSwitch();
    const disconnectAndWait = async (onDisconnected?: () => void) => {
      const refused = proxy.refuseConnections();
      proxy.disconnect();
      await refused;
      onDisconnected?.();
      await client.waitForTurnTerminal(chatId, started.turnId);
      await expectControllerLog(fixture, `Waiting for executor ${executorId} before dispatching ${chatId}/${offline.entryId}`, 35_000);
      expect((await client.getExecutionControl(chatId)).queue.pause).toBeNull();
    };
    const finishLocal = () => held.releaseText('first Local answer');

    switch (edit) {
      case 'delete':
      case 'move': {
        const healthy = await switchTo(source, 'local', dirs.project, 'healthy replacement');
        const cursor = client.markEvents();
        await disconnectAndWait(finishLocal);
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
        break;
      }
      case 'disable':
      case 'reconnect': {
        const cursor = client.markEvents();
        await disconnectAndWait(finishLocal);
        if (edit === 'disable') await expectDisabledExecutorPause(fixture, chatId, offline.entryId, cursor);
        else await expectReconnectedDispatch(fixture, proxy, chatId, cursor);
        break;
      }
      case 'shutdown during validation':
      case 'quick reconnect during validation':
      case 'disconnect during validation': {
        const cursor = client.markEvents();
        const requested = holdValidationReply();
        finishLocal();
        await requested;
        if (edit === 'shutdown during validation') {
          await client.close();
          await fixture.garcon.stop();
          expect(fixture.garcon.logs.some(line => line.includes('shutdown background phases timed out'))).toBe(false);
          break;
        }
        if (edit === 'quick reconnect during validation') proxy.disconnect();
        else await disconnectAndWait();
        await expectReconnectedDispatch(fixture, proxy, chatId, cursor);
        break;
      }
    }
  } finally {
    held.releaseText('fixture cleanup');
  }
}

for (const executionBackend of remoteLaneBackends()) {
  for (const edit of remoteScenarios) {
    test(`handles a queued remote handoff across ${edit} (${executionBackend})`, async () => {
      let proxy: LinkProxy | undefined;
      try {
        await withIntegrationFixture(`queued-handoff-offline-${edit}`, async (fixture) => {
          if (!proxy) throw new Error('Expected a remote executor connection');
          await exerciseRemoteHandoff(fixture, proxy, executionBackend, edit);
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
