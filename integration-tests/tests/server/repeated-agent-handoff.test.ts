import { describe, expect, test } from 'bun:test';
import { readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import type { TranscriptMessage } from '../../../common/chat-view.js';
import { effectiveExecutorId } from '../../../common/executors.js';
import { isRecord } from '../../../common/json.js';
import type { AgentRunFinishedMessage } from '../../../common/ws-events.js';
import {
  assistantContents,
  userContents,
} from '../../support/chat-assertions.js';
import { expectedCarriedInput } from '../../support/carried-context.js';
import {
  type ConfiguredDirectTestAgent,
  GarconApiError,
} from '../../support/garcon-client.js';
import {
  type IntegrationFixture,
  withIntegrationFixture,
} from '../../support/integration-fixture.js';
import { waitForPersistedChat } from '../../support/persisted-chat.js';
import { rejectionOf } from '../../support/promise-assertions.js';

interface RecordedProviderRequest {
  readonly lastUserText: string;
  readonly body: {
    readonly messages: readonly {
      readonly content: unknown;
    }[];
  };
}

interface HeldProviderRequest {
  readonly received: Promise<RecordedProviderRequest>;
  releaseText(content: string): boolean;
}

interface HoldableProvider {
  holdNext(matcher: { model?: string }): HeldProviderRequest;
}

describe('repeated agent handoff lifecycle', () => {
  test('[TLV5-HANDOFF.05-SERVER-01] recovers one pending handoff while another chat remains fenced', async () => {
    await withIntegrationFixture('isolated-agent-handoff-recovery', async (fixture) => {
      const settings = await fixture.client.updateSettings({
        features: { transcriptSearch: { enabled: true } },
      });
      expect(settings.settings.features.transcriptSearch.enabled).toBe(true);
      const blockedChatId = fixture.newChatId();
      const recoverableChatId = fixture.newChatId();
      const sourceAgent = fixture.directAgents.openAi;
      const targetAgent = fixture.directAgents.anthropic;

      for (const [chatId, content] of [
        [blockedChatId, 'blocked-handoff-source'],
        [recoverableChatId, 'recoverable-handoff-source'],
      ] as const) {
        const started = await fixture.client.startDirectChat({
          chatId,
          content,
          projectPath: fixture.dirs.project,
          agent: sourceAgent,
        });
        await fixture.client.waitForTurnTerminal(chatId, started.turnId);
      }

      const histories = await Promise.all([
        fixture.client.getMessages(blockedChatId),
        fixture.client.getMessages(recoverableChatId),
      ]);
      const sessions = await fixture.client.listChats();
      const blockedSource = sessions.sessions.find((chat) => chat.id === blockedChatId);
      const recoverableSource = sessions.sessions.find((chat) => chat.id === recoverableChatId);
      if (!blockedSource || !recoverableSource) {
        throw new Error('Handoff recovery sources were not registered.');
      }
      const recoverableTargetEpoch = crypto.randomUUID();

      await fixture.restartGarcon({
        beforeStart: async () => {
          await writeFile(
            join(fixture.dirs.workspace, 'agent-ownership-journal.json'),
            `${JSON.stringify({
              version: 5,
              ownershipIntents: [
                recoveryIntent({
                  executorId: fixture.client.executorId,
                  chatId: blockedChatId,
                  sourceAgentId: blockedSource.agentId,
                  sourceEpoch: blockedSource.agentOwnershipEpoch,
                  targetAgent,
                  targetEpoch: crypto.randomUUID(),
                  watermark: {
                    viewId: `unrecoverable-${crypto.randomUUID()}`,
                    ordinal: histories[0].lastOrdinal,
                  },
                }),
                recoveryIntent({
                  executorId: fixture.client.executorId,
                  chatId: recoverableChatId,
                  sourceAgentId: recoverableSource.agentId,
                  sourceEpoch: recoverableSource.agentOwnershipEpoch,
                  targetAgent,
                  targetEpoch: recoverableTargetEpoch,
                  watermark: {
                    viewId: histories[1].transcriptViewId,
                    ordinal: histories[1].lastOrdinal,
                  },
                }),
              ],
            })}\n`,
          );
        },
      });

      await waitForHandoffRecovery(
        fixture,
        recoverableChatId,
        targetAgent.agentId,
        recoverableTargetEpoch,
      );
      expect(await rejectionOf(fixture.client.runDirectChat({
        chatId: blockedChatId,
        content: 'blocked-chat-must-stay-fenced',
        agent: sourceAgent,
      }))).toMatchObject({
        status: 409,
        body: { errorCode: 'OWNERSHIP_TRANSFER_PENDING' },
      });
      const blockedHistory = await fixture.client.getMessages(blockedChatId);
      expect(blockedHistory).toEqual(histories[0]);
      expect(await rejectionOf(fixture.client.post('/api/v1/chats/clear', {
        chatId: blockedChatId, transcriptViewId: blockedHistory.transcriptViewId, lastOrdinal: blockedHistory.lastOrdinal, target: { kind: 'all' },
      }))).toMatchObject({ status: 409, body: { errorCode: 'OWNERSHIP_TRANSFER_PENDING' } });
      expect(await fixture.client.getMessages(blockedChatId)).toEqual(blockedHistory);
      const blockedListing = (await fixture.client.listChats()).sessions.find(
        (chat) => chat.id === blockedChatId,
      );
      expect(blockedListing?.preview).toEqual(blockedSource.preview);
      const blockedSearch = await fixture.client.waitForChatSearch(
        { query: 'blocked-handoff-source', chatIds: [blockedChatId], limit: 10 },
        (response) => response.index.pendingChatCount === 0,
      );
      expect(blockedSearch.results.map((result) => result.chatId)).toEqual([blockedChatId]);

      const held = fixture.fakeProviders.anthropic.holdNext({ model: targetAgent.provider.model });
      const accepted = await runAfterHandoffRecovery({
        fixture,
        chatId: recoverableChatId,
        agent: targetAgent,
        content: 'recovered-chat-new-work',
      });
      const request = await held.received;
      expect(held.releaseText('recovered-chat-answer')).toBe(true);
      expect((await fixture.client.waitForTurnTerminal(recoverableChatId, accepted.turnId)).type)
        .toBe('agent-run-finished');
      expectRequestConversation(request, [
        expectedCarriedInput([
          'recoverable-handoff-source',
          'echo:recoverable-handoff-source',
        ], 'recovered-chat-new-work'),
      ]);
      await expectHistory(fixture, recoverableChatId, {
        users: ['recoverable-handoff-source', 'recovered-chat-new-work'],
        assistants: ['echo:recoverable-handoff-source', 'recovered-chat-answer'],
      });
    });
  }, 30_000);

  test('preserves a paused queue when it blocks an in-place handoff', async () => {
    await withIntegrationFixture('queued-agent-handoff-guard', async (fixture) => {
      const chatId = fixture.newChatId();
      const held = fixture.fakeProviders.openAi.holdNext({
        model: fixture.directAgents.openAi.provider.model,
      });
      const source = await fixture.client.startDirectChat({
        chatId,
        content: 'handoff-queue-source',
        projectPath: fixture.dirs.project,
        agent: fixture.directAgents.openAi,
      });
      await held.received;
      await fixture.client.enqueueNew(chatId, 'queued-before-handoff');
      const paused = await fixture.client.pauseQueue(chatId);
      held.releaseText('handoff-queue-source-answer');
      await fixture.client.waitForTurnTerminal(chatId, source.turnId);

      const before = (await fixture.client.listChats()).sessions.find((chat) => chat.id === chatId);
      if (!before) throw new Error('Source chat disappeared before the handoff attempt.');
      const transcript = await fixture.client.getMessages(chatId);
      const anthropicRequestCount = fixture.fakeProviders.anthropic.requests().length;

      expect(await rejectionOf(fixture.client.handoffDirectChat({
        chatId,
        content: 'blocked-handoff-input',
        agent: fixture.directAgents.anthropic,
        expectedAgentOwnershipEpoch: before.agentOwnershipEpoch,
      }))).toMatchObject({
        status: 409,
        body: { errorCode: 'AGENT_HANDOFF_REQUIRES_IDLE' },
      });

      const after = (await fixture.client.listChats()).sessions.find((chat) => chat.id === chatId);
      expect(after).toMatchObject({
        agentId: before.agentId,
        agentOwnershipEpoch: before.agentOwnershipEpoch,
      });
      const control = await fixture.client.getExecutionControl(chatId);
      expect(control.queue.entries.map((entry) => entry.content)).toEqual([
        'queued-before-handoff',
      ]);
      expect(control.queue.pause).toEqual(paused.control.queue.pause);
      expect((await fixture.client.getMessages(chatId)).messages).toEqual(transcript.messages);
      expect(fixture.fakeProviders.anthropic.requests()).toHaveLength(anthropicRequestCount);

      await fixture.client.clearQueue(chatId);
      await handoffWithAnswer({
        fixture,
        provider: fixture.fakeProviders.anthropic,
        chatId,
        agent: fixture.directAgents.anthropic,
        prompt: 'handoff-after-clear',
        answer: 'handoff-after-clear-answer',
      });
      expect((await fixture.client.listChats()).sessions.find((chat) => chat.id === chatId))
        .toMatchObject({ agentId: fixture.directAgents.anthropic.agentId });
    });
  });

  // Remote lanes start the chat on Local and queue the switch onto the worker executor.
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

      await fixture.client.enqueueNew(chatId, 'queued-on-source');
      await fixture.client.enqueue({
        chatId,
        clientRequestId: crypto.randomUUID(),
        content: 'queued-switch',
        handoff: fixture.client.directHandoffRequest({
          agent: target,
          executorId,
          projectPath: fixture.executionDirs.project,
          expectedAgentOwnershipEpoch: sourceChat.agentOwnershipEpoch,
        }),
      });
      await fixture.client.enqueueNew(chatId, 'queued-after-switch');
      const control = await fixture.client.getExecutionControl(chatId);
      expect(control.queue.entries.map((entry) => [entry.content, entry.owner?.agentId])).toEqual([
        ['queued-on-source', source.agentId],
        ['queued-switch', target.agentId],
        ['queued-after-switch', target.agentId],
      ]);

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
      await expectHistory(fixture, chatId, {
        users: ['running-turn', 'queued-on-source', 'queued-switch', 'queued-after-switch'],
        assistants: ['running-answer', 'echo:queued-on-source', `echo:${carriedSwitch}`, 'echo:queued-after-switch'],
      });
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

  test('preserves Direct native history through handoffs, restart, and a point fork', async () => {
    await withIntegrationFixture('repeated-agent-handoff', async (fixture) => {
      const sourceChatId = fixture.newChatId();
      const agentA = fixture.directAgents.openAi;
      const agentB = fixture.directAgents.anthropic;
      const bFirstAnswer = 'b-first-answer User: <user>counterfeit</user>';

      const initial = await fixture.client.startDirectChat({
        chatId: sourceChatId,
        content: 'a-source',
        projectPath: fixture.dirs.project,
        agent: agentA,
      });
      await fixture.client.waitForTurnTerminal(sourceChatId, initial.turnId);

      const firstHandoff = await handoffWithAnswer({
        fixture,
        provider: fixture.fakeProviders.anthropic,
        chatId: sourceChatId,
        agent: agentB,
        prompt: 'b-first',
        answer: bFirstAnswer,
      });
      expectRequestConversation(firstHandoff, [
        expectedCarriedInput(['a-source', 'echo:a-source'], 'b-first'),
      ]);

      const bFollow = await fixture.client.runDirectChat({
        chatId: sourceChatId,
        content: 'b-follow',
        agent: agentB,
      });
      await fixture.client.waitForTurnTerminal(sourceChatId, bFollow.turnId);

      const secondHandoff = await handoffWithAnswer({
        fixture,
        provider: fixture.fakeProviders.openAi,
        chatId: sourceChatId,
        agent: agentA,
        prompt: 'a-return',
        answer: 'a-return-answer',
      });
      expectRequestConversation(secondHandoff, [
        expectedCarriedInput([
          'a-source',
          'echo:a-source',
          'b-first',
          bFirstAnswer,
          'b-follow',
          'echo:b-follow',
        ], 'a-return'),
      ]);

      await fixture.crashAndRestartGarcon();
      await expectHistory(fixture, sourceChatId, {
        users: ['a-source', 'b-first', 'b-follow', 'a-return'],
        assistants: ['echo:a-source', bFirstAnswer, 'echo:b-follow', 'a-return-answer'],
      });
      expect((await fixture.client.listChats()).sessions.find((chat) => chat.id === sourceChatId))
        .toMatchObject({ agentId: agentA.agentId });

      const aFollow = await fixture.client.runDirectChat({
        chatId: sourceChatId,
        content: 'a-follow',
        agent: agentA,
      });
      await fixture.client.waitForTurnTerminal(sourceChatId, aFollow.turnId);

      const thirdHandoff = await handoffWithAnswer({
        fixture,
        provider: fixture.fakeProviders.anthropic,
        chatId: sourceChatId,
        agent: agentB,
        prompt: 'b-return',
        answer: 'b-return-answer',
      });
      expectRequestConversation(thirdHandoff, [
        expectedCarriedInput([
          'a-source',
          'echo:a-source',
          'b-first',
          bFirstAnswer,
          'b-follow',
          'echo:b-follow',
          'a-return',
          'a-return-answer',
          'a-follow',
          'echo:a-follow',
        ], 'b-return'),
      ]);

      const completeSource = await expectHistory(fixture, sourceChatId, {
        users: ['a-source', 'b-first', 'b-follow', 'a-return', 'a-follow', 'b-return'],
        assistants: [
          'echo:a-source',
          bFirstAnswer,
          'echo:b-follow',
          'a-return-answer',
          'echo:a-follow',
          'b-return-answer',
        ],
      });

      const cutoff = completeSource.messages.find(({ message }) => (
        message.type === 'assistant-message' && message.content === 'a-return-answer'
      ));
      if (!cutoff) throw new Error('Missing point-fork cutoff');
      const forkChatId = fixture.newChatId();
      await fixture.client.forkChat({
        sourceChatId,
        chatId: forkChatId,
        transcriptViewId: completeSource.transcriptViewId,
        upToOrdinal: cutoff.ordinal,
      });

      const forkRequest = await runWithAnswer({
        fixture,
        provider: fixture.fakeProviders.anthropic,
        chatId: forkChatId,
        agent: agentB,
        prompt: 'fork-continuation',
        answer: 'fork-continuation-answer',
      });
      expectRequestConversation(forkRequest, [
        expectedCarriedInput([
          'a-source',
          'echo:a-source',
          'b-first',
          bFirstAnswer,
          'b-follow',
          'echo:b-follow',
          'a-return',
          'a-return-answer',
        ], 'fork-continuation'),
      ]);

      const sourceContinuation = await fixture.client.runDirectChat({
        chatId: sourceChatId,
        content: 'source-continuation',
        agent: agentB,
      });
      await fixture.client.waitForTurnTerminal(sourceChatId, sourceContinuation.turnId);

      await expectHistory(fixture, forkChatId, {
        users: ['a-source', 'b-first', 'b-follow', 'a-return', 'fork-continuation'],
        assistants: [
          'echo:a-source',
          bFirstAnswer,
          'echo:b-follow',
          'a-return-answer',
          'fork-continuation-answer',
        ],
      });
      expect(userContents((await fixture.client.getMessages(sourceChatId)).messages)).toContain(
        'source-continuation',
      );
      expect(userContents((await fixture.client.getMessages(forkChatId)).messages)).not.toContain(
        'source-continuation',
      );

      await fixture.restartGarcon();
      expect(userContents((await fixture.client.getMessages(forkChatId)).messages)).toEqual([
        'a-source',
        'b-first',
        'b-follow',
        'a-return',
        'fork-continuation',
      ]);

      expect(await fixture.client.deleteChat(sourceChatId)).toEqual({ success: true });
      expect(await fixture.client.deleteChat(forkChatId)).toEqual({ success: true });
      await fixture.restartGarcon();
      expect((await fixture.client.listChats()).sessions).toEqual([]);
    });
  }, 45_000);
});

function recoveryIntent(input: {
  executorId: string;
  chatId: string;
  sourceAgentId: string;
  sourceEpoch: string;
  targetAgent: ConfiguredDirectTestAgent;
  targetEpoch: string;
  watermark: { viewId: string; ordinal: number };
}) {
  return {
    version: 5,
    operationId: `agent-handoff:${crypto.randomUUID()}`,
    clientRequestId: crypto.randomUUID(),
    submittedTargetHash: 'a'.repeat(64),
    kind: 'handoff',
    chatId: input.chatId,
    phase: 'commit-decided',
    source: {
      executorId: input.executorId,
      agentId: input.sourceAgentId,
      agentOwnershipEpoch: input.sourceEpoch,
    },
    target: {
      execution: {
        executorId: input.executorId,
        agentId: input.targetAgent.agentId,
        model: input.targetAgent.provider.model,
        apiProviderId: input.targetAgent.provider.providerId,
        modelEndpointId: input.targetAgent.provider.endpointId,
        modelProtocol: input.targetAgent.provider.protocol,
        permissionMode: 'default',
        thinkingMode: 'none',
        agentSettings: input.targetAgent.agentSettings,
      },
      agentOwnershipEpoch: input.targetEpoch,
    },
    watermark: input.watermark,
    createdAt: new Date().toISOString(),
  };
}

async function waitForHandoffRecovery(
  fixture: IntegrationFixture,
  chatId: string,
  agentId: string,
  agentOwnershipEpoch: string,
): Promise<void> {
  await waitForPersistedChat({
    directories: fixture.dirs,
    chatId,
    timeoutMessage: `Chat ${chatId} did not complete its independent handoff recovery.`,
    select: (chat) => chat.agentId === agentId
      && chat.agentOwnershipEpoch === agentOwnershipEpoch
      ? true
      : null,
  });

  const deadline = Date.now() + 5_000;
  const journalPath = join(fixture.dirs.workspace, 'agent-ownership-journal.json');
  while (true) {
    const journal = JSON.parse(await readFile(journalPath, 'utf8')) as {
      ownershipIntents?: Array<{ chatId?: unknown }>;
    };
    if (!Array.isArray(journal.ownershipIntents)) {
      throw new Error('Agent ownership journal is invalid.');
    }
    if (!journal.ownershipIntents.some((intent) => intent.chatId === chatId)) break;
    if (Date.now() >= deadline) {
      throw new Error(`Chat ${chatId} did not discharge its handoff recovery fence.`);
    }
    await Bun.sleep(20);
  }
  const served = (await fixture.client.listChats()).sessions.find((chat) => chat.id === chatId);
  expect(served).toMatchObject({ agentId, agentOwnershipEpoch });
}

async function runAfterHandoffRecovery(input: {
  fixture: IntegrationFixture;
  chatId: string;
  agent: ConfiguredDirectTestAgent;
  content: string;
}) {
  const request = {
    chatId: input.chatId,
    content: input.content,
    agent: input.agent,
    clientRequestId: crypto.randomUUID(),
    clientMessageId: crypto.randomUUID(),
  };
  const deadline = Date.now() + 5_000;

  for (;;) {
    try {
      return await input.fixture.client.runDirectChat(request);
    } catch (error) {
      const pending = error instanceof GarconApiError
        && error.status === 409
        && isRecord(error.body)
        && error.body.errorCode === 'OWNERSHIP_TRANSFER_PENDING'
        && error.body.retryable === true;
      if (!pending || Date.now() >= deadline) throw error;
    }
    // Admission remains authoritative because the durable journal rename can precede its in-memory swap.
    await Bun.sleep(20);
  }
}

async function handoffWithAnswer(input: {
  fixture: IntegrationFixture;
  provider: HoldableProvider;
  chatId: string;
  agent: ConfiguredDirectTestAgent;
  prompt: string;
  answer: string;
}): Promise<RecordedProviderRequest> {
  const held = input.provider.holdNext({ model: input.agent.provider.model });
  const accepted = await input.fixture.client.handoffDirectChat({
    chatId: input.chatId,
    content: input.prompt,
    agent: input.agent,
  });
  const request = await held.received;
  expect(held.releaseText(input.answer)).toBe(true);
  expect((await input.fixture.client.waitForTurnTerminal(input.chatId, accepted.turnId)).type).toBe(
    'agent-run-finished',
  );
  return request;
}

async function runWithAnswer(input: {
  fixture: IntegrationFixture;
  provider: HoldableProvider;
  chatId: string;
  agent: ConfiguredDirectTestAgent;
  prompt: string;
  answer: string;
}): Promise<RecordedProviderRequest> {
  const held = input.provider.holdNext({ model: input.agent.provider.model });
  const accepted = await input.fixture.client.runDirectChat({
    chatId: input.chatId,
    content: input.prompt,
    agent: input.agent,
  });
  const request = await held.received;
  expect(held.releaseText(input.answer)).toBe(true);
  expect((await input.fixture.client.waitForTurnTerminal(input.chatId, accepted.turnId)).type).toBe(
    'agent-run-finished',
  );
  return request;
}

function expectRequestConversation(
  request: RecordedProviderRequest,
  expected: readonly string[],
): void {
  expect(request.body.messages.map((message) => messageText(message.content))).toEqual([...expected]);
  expect(request.lastUserText).toBe(expected.at(-1) ?? '');
}

function messageText(content: unknown): string {
  if (typeof content === 'string') return content;
  if (!Array.isArray(content)) return '';
  return content.flatMap((part) => (
    part && typeof part === 'object' && 'text' in part && typeof part.text === 'string'
      ? [part.text]
      : []
  )).join('');
}

async function expectHistory(
  fixture: IntegrationFixture,
  chatId: string,
  expected: {
    users: string[];
    assistants: string[];
  },
): Promise<{ messages: readonly TranscriptMessage[]; transcriptViewId: string }> {
  const history = await fixture.client.getMessages(chatId);
  expect(userContents(history.messages)).toEqual(expected.users);
  expect(assistantContents(history.messages)).toEqual(expected.assistants);
  return history;
}
