import { Database } from 'bun:sqlite';
import { describe, expect, test } from 'bun:test';
import { mkdir, readFile, rename, rmdir, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import type {
  AgentHandoffCommandRequest,
  ExecutionSettingsPatchRequest,
  ModelPatchRequest,
} from '../../../contract/chat-command-contracts.js';
import type { ChatDetailsResponse } from '../../../contract/chat-details.js';
import type { ChatListEntry } from '../../../contract/chat-list.js';
import type { TranscriptMessage } from '../../../contract/chat-view.js';
import { effectiveExecutorId } from '../../../contract/executors.js';
import { isRecord } from '../../../contract/json.js';
import type {
  ChatReadUpdatedV1Message,
  ChatSessionCreatedMessage,
} from '../../../contract/ws-events.js';
import {
  assistantContents,
  userContents,
} from '../../support/chat-assertions.js';
import { expectedCarriedInput } from '../../support/carried-context.js';
import {
  type ChatMessagesPage,
  type ConfiguredDirectTestAgent,
  GarconApiError,
} from '../../support/garcon-client.js';
import {
  type IntegrationFixture,
  withIntegrationFixture,
} from '../../support/integration-fixture.js';
import {
  waitForPersistedChat,
  waitForPersistedNativeSession,
} from '../../support/persisted-chat.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import { probeTranscriptLedger, transcriptLedgerPath } from '../../support/transcript-ledger-probe.js';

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

interface HandoffIntent {
  readonly kind: 'handoff';
  readonly chatId: string;
  readonly clientRequestId: string;
  readonly phase: string;
  readonly source: { agentId: string; agentOwnershipEpoch: string };
  readonly target: { execution: Record<string, unknown>; agentOwnershipEpoch: string };
}

const PENDING_HANDOFF = { status: 409, body: { errorCode: 'OWNERSHIP_TRANSFER_PENDING', retryable: true } };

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
      await expectPendingHandoffFence({
        fixture,
        history: blockedHistory,
        source: blockedSource,
        sourceAgent,
        targetAgent,
      });
    });
  }, 120_000);

  test('replays a handoff held by a failing registry as one decision and keeps one switch across restart', async () => {
    await withIntegrationFixture('pending-handoff-replay', async (fixture) => {
      const sourceAgent = fixture.directAgents.openAi;
      const targetAgent = fixture.directAgents.anthropic;
      const executorId = fixture.client.executorId;
      const chatId = fixture.newChatId();
      const ledger = transcriptLedgerPath(fixture.dirs.workspace, chatId);
      const registry = join(fixture.dirs.workspace, 'chats.json');
      const heldRegistry = join(fixture.dirs.workspace, 'held-chats.json');
      const executors = async () => {
        const served = (await fixture.client.listChats()).sessions.find((chat) => chat.id === chatId);
        const persisted = (await persistedChats(fixture))[chatId];
        if (!served || !persisted) throw new Error(`Chat ${chatId} left the served or persisted registry.`);
        return [effectiveExecutorId(served.executorId), effectiveExecutorId(persisted.executorId)];
      };
      const first = await fixture.client.startDirectChat({
        chatId,
        content: 'before-registry-hold',
        projectPath: fixture.dirs.project,
        agent: sourceAgent,
      });
      expect((await fixture.client.waitForTurnTerminal(chatId, first.turnId)).type).toBe('agent-run-finished');
      await waitForPersistedNativeSession({
        directories: fixture.dirs, chatId, agentId: sourceAgent.agentId,
      });
      const source = (await fixture.client.listChats()).sessions.find((chat) => chat.id === chatId);
      if (!source) throw new Error(`Chat ${chatId} was not registered before its registry was held.`);
      const before = probeTranscriptLedger(ledger);
      const instance = (await fixture.client.getExecutionControl(chatId)).serverInstanceId;
      const selection = {
        chatId,
        clientRequestId: crypto.randomUUID(),
        handoff: fixture.client.directHandoffRequest({
          agent: targetAgent, expectedAgentOwnershipEpoch: source.agentOwnershipEpoch,
        }),
      } satisfies AgentHandoffCommandRequest;
      const select = (request: AgentHandoffCommandRequest) => fixture.client.post('/api/v1/chats/agent-handoff', request);
      const oneSwitch = [...before, expect.objectContaining({
        ordinal: before.at(-1)!.ordinal + 1,
        kind: 'agent-switch',
        value: expect.objectContaining({
          fromAgentId: sourceAgent.agentId,
          toAgentId: targetAgent.agentId,
          fromExecutorId: executorId,
          toExecutorId: executorId,
        }),
      })];
      await rename(registry, heldRegistry);
      await mkdir(registry);
      let targetEpoch: string;
      try {
        expect(await rejectionOf(select(selection))).toMatchObject(PENDING_HANDOFF);
        const decided = await pendingHandoffs(fixture, chatId);
        expect(decided).toHaveLength(1);
        const decision = decided[0]!;
        targetEpoch = decision.target.agentOwnershipEpoch;
        expect(targetEpoch).toBeString();
        expect(targetEpoch.length).toBeGreaterThan(0);
        expect(targetEpoch).not.toBe(source.agentOwnershipEpoch);
        expect(structuredClone(decision)).toMatchObject({
          kind: 'handoff',
          chatId,
          clientRequestId: selection.clientRequestId,
          phase: 'commit-decided',
          source: { agentId: sourceAgent.agentId, agentOwnershipEpoch: source.agentOwnershipEpoch },
          target: {
            execution: selection.handoff.target,
            agentOwnershipEpoch: expect.any(String),
          },
        });
        expect(await rejectionOf(select(selection))).toMatchObject(PENDING_HANDOFF);
        expect(await pendingHandoffs(fixture, chatId)).toEqual(decided);
        expect(await rejectionOf(select({
          ...selection,
          handoff: { ...selection.handoff, target: { ...selection.handoff.target, permissionMode: 'manualBypass' } },
        }))).toMatchObject({ status: 409, body: { errorCode: 'IDEMPOTENCY_CONFLICT', retryable: false } });
        expect(await pendingHandoffs(fixture, chatId)).toEqual(decided);
        expect(probeTranscriptLedger(ledger)).toEqual(oneSwitch);
        expect(fixture.fakeProviders.anthropic.requests()).toHaveLength(0);
      } finally {
        await rmdir(registry);
      }
      await waitForHandoffRecovery(fixture, chatId, targetAgent.agentId, targetEpoch);
      expect((await fixture.client.getExecutionControl(chatId)).serverInstanceId).toBe(instance);
      expect(probeTranscriptLedger(ledger)).toEqual(oneSwitch);
      expect(await executors()).toEqual([executorId, executorId]);

      await fixture.restartGarcon();
      const { client } = fixture;
      expect((await client.getExecutionControl(chatId)).serverInstanceId).not.toBe(instance);
      expect(probeTranscriptLedger(ledger)).toEqual(oneSwitch);
      expect(await pendingHandoffs(fixture, chatId)).toEqual([]);
      expect((await client.listChats()).sessions.find((chat) => chat.id === chatId))
        .toMatchObject({ agentId: targetAgent.agentId, agentOwnershipEpoch: targetEpoch });
      expect(await executors()).toEqual([executorId, executorId]);
      expect(fixture.fakeProviders.anthropic.requests()).toHaveLength(0);
    });
  }, 120_000);

  test('[TLV5-HANDOFF.07-SERVER-01] advances the binding boundary before the new owner establishes its session', async () => {
    await withIntegrationFixture('handoff-establishes-new-session', async (fixture) => {
      const chatId = fixture.newChatId();
      const sourceAgent = fixture.directAgents.openAi;
      const targetAgent = fixture.directAgents.anthropic;
      const ledger = transcriptLedgerPath(fixture.dirs.workspace, chatId);
      const details = () => fixture.client.get<ChatDetailsResponse>(`/api/v1/chats/details?chatId=${chatId}`);
      const initial = await fixture.client.startDirectChat({
        chatId, content: 'Synthetic source input before a handoff', projectPath: fixture.dirs.project, agent: sourceAgent,
      });
      expect((await fixture.client.waitForTurnTerminal(chatId, initial.turnId)).type).toBe('agent-run-finished');
      const source = (await fixture.client.listChats()).sessions.find(({ id }) => id === chatId);
      if (!source) throw new Error('Handoff source was not registered.');
      const sourceId = (await details()).agentSessionId;
      expect(sourceId).toBeString();
      const before = probeTranscriptLedger(ledger);
      expect(before.filter(({ kind }) => kind === 'session').map(({ value }) => value.agentSessionId)).toEqual([sourceId]);
      const sourceView = (await fixture.client.getMessages(chatId)).transcriptViewId;

      const request = {
        chatId,
        clientRequestId: crypto.randomUUID(),
        handoff: {
          expectedAgentOwnershipEpoch: source.agentOwnershipEpoch,
          target: {
            agentId: targetAgent.agentId,
            model: targetAgent.provider.model,
            apiProviderId: targetAgent.provider.providerId,
            modelEndpointId: targetAgent.provider.endpointId,
            modelProtocol: targetAgent.provider.protocol,
            permissionMode: 'default',
            thinkingMode: 'none',
            agentSettings: targetAgent.agentSettings,
          },
        },
      } satisfies AgentHandoffCommandRequest;
      const targetRequests = fixture.fakeProviders.anthropic.requests().length;
      await fixture.client.post('/api/v1/chats/agent-handoff', request);
      expect((await details()).agentSessionId).toBeNull();
      expect(fixture.fakeProviders.anthropic.requests()).toHaveLength(targetRequests);
      const switched = probeTranscriptLedger(ledger);
      expect(switched.slice(0, before.length)).toEqual(before);
      expect(switched.slice(before.length)).toEqual([
        expect.objectContaining({
          ordinal: before.at(-1)!.ordinal + 1,
          kind: 'agent-switch',
          value: expect.objectContaining({ fromAgentId: sourceAgent.agentId, toAgentId: targetAgent.agentId }),
        }),
      ]);
      const boundary = switched.at(-1)!.ordinal;
      const database = new Database(ledger, { readonly: true });
      try {
        expect(database.query(`
          SELECT view_id AS viewId, content_start_ordinal AS contentStart
          FROM transcript_views WHERE status = 'current'
        `).get()).toEqual({ viewId: sourceView, contentStart: boundary + 1 });
      } finally {
        database.close();
      }

      const held = fixture.fakeProviders.anthropic.holdNext({ model: targetAgent.provider.model });
      const cursor = fixture.client.markEvents();
      const targetReply = 'Synthetic new owner reply';
      const target = await fixture.client.runDirectChat({ chatId, agent: targetAgent, content: 'Synthetic new owner input' });
      try {
        await held.received;
        await fixture.client.waitForEvent(
          (event): event is ChatSessionCreatedMessage => event.type === 'chat-session-created' && event.chatId === chatId,
          'the new owner establishing its session',
          { afterIndex: cursor },
        );
        const targetId = (await details()).agentSessionId;
        expect(targetId).toBeString();
        expect(targetId).not.toBe(sourceId);
        const newBinding = probeTranscriptLedger(ledger).filter(({ ordinal }) => ordinal > boundary);
        expect(newBinding.map(({ kind }) => kind)).toEqual(['user-input', 'notice', 'session']);
        expect(newBinding[1]?.value.message).toBe('Earlier chat history was small enough to carry over as context.');
        expect(newBinding[2]?.value.agentSessionId).toBe(targetId);
      } finally {
        expect(held.releaseText(targetReply)).toBe(true);
      }
      expect((await fixture.client.waitForTurnTerminal(chatId, target.turnId)).type).toBe('agent-run-finished');
      const rows = probeTranscriptLedger(ledger);
      expect(rows.slice(0, switched.length)).toEqual(switched);
      expect(rows.filter(({ ordinal }) => ordinal > boundary).map(({ kind }) => kind))
        .toEqual(['user-input', 'notice', 'session', 'provider-row', 'run-ended']);
      expect(rows.at(-2)?.value).toMatchObject({ type: 'assistant-message', content: targetReply });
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

  const deadline = Date.now() + 30_000;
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
  const deadline = Date.now() + 30_000;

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

async function pendingHandoffs(fixture: IntegrationFixture, chatId: string): Promise<HandoffIntent[]> {
  const journal = JSON.parse(
    await readFile(join(fixture.dirs.workspace, 'agent-ownership-journal.json'), 'utf8'),
  ) as { ownershipIntents: HandoffIntent[] };
  return journal.ownershipIntents.filter((intent) => intent.kind === 'handoff' && intent.chatId === chatId);
}

async function persistedChats(
  fixture: IntegrationFixture,
): Promise<Record<string, { executorId?: string | null }>> {
  const registry = JSON.parse(await readFile(join(fixture.dirs.workspace, 'chats.json'), 'utf8')) as {
    sessions: Record<string, { executorId?: string | null }>;
  };
  return registry.sessions;
}

async function expectPendingHandoffFence(input: {
  fixture: IntegrationFixture;
  history: ChatMessagesPage;
  source: ChatListEntry;
  sourceAgent: ConfiguredDirectTestAgent;
  targetAgent: ConfiguredDirectTestAgent;
}): Promise<void> {
  const { fixture, history, source, sourceAgent, targetAgent } = input;
  const { client, fakeProviders } = fixture;
  const chatId = source.id;
  const epoch = source.agentOwnershipEpoch;
  const destination = join(fixture.executionDirs.project, 'pending-handoff-destination');
  const anthropicRequests = fakeProviders.anthropic.requests().length;
  const readCursor = client.markEvents();
  expect(await client.markChatsRead([{ chatId, lastReadAt: new Date().toISOString() }]))
    .toMatchObject({ success: true });
  await client.waitForEvent(
    (event): event is ChatReadUpdatedV1Message => event.type === 'chat-read-updated-v1' && event.chatId === chatId,
    'the read receipt for the fenced chat',
    { afterIndex: readCursor },
  );
  await mkdir(destination);
  const admissions: Array<readonly [string, string, (path: string) => PromiseLike<unknown>]> = [
    ['PATCH', '/api/v1/chats/execution-settings', (path) => client.patch(path, {
      chatId, expectedAgentOwnershipEpoch: epoch, thinkingMode: 'medium',
    } satisfies ExecutionSettingsPatchRequest)],
    ['PATCH', '/api/v1/chats/model', (path) => client.patch(path, {
      chatId, expectedAgentOwnershipEpoch: epoch, model: sourceAgent.provider.model,
    } satisfies ModelPatchRequest)],
    ['PATCH', '/api/v1/chats/project-path', () => client.updateProjectPath({ chatId, projectPath: destination })],
    ['PATCH', '/api/v1/chats/execution-settings', (path) => client.patch(path, {
      chatId, expectedAgentOwnershipEpoch: 'stale-epoch', thinkingMode: 'medium',
    } satisfies ExecutionSettingsPatchRequest)],
    ['POST', '/api/v1/chats/agent-handoff', (path) => client.post(path, {
      chatId, clientRequestId: crypto.randomUUID(),
      handoff: client.directHandoffRequest({ agent: targetAgent, expectedAgentOwnershipEpoch: epoch }),
    } satisfies AgentHandoffCommandRequest)],
    ['POST', '/api/v1/chats/run', () => client.handoffDirectChat({
      chatId, content: 'competing-handoff-input', agent: targetAgent, expectedAgentOwnershipEpoch: epoch,
    })],
    ['POST', '/api/v1/chats/queue/entries', () => client.enqueue({
      chatId, clientRequestId: crypto.randomUUID(), content: 'queued-while-pending',
    })],
  ];
  for (const [method, path, admission] of admissions) {
    expect(await rejectionOf(admission(path))).toMatchObject({ method, path, ...PENDING_HANDOFF });
  }
  expect((await client.getExecutionControl(chatId)).queue).toMatchObject({ entries: [], pause: null });
  expect((await client.listChats()).sessions.find((chat) => chat.id === chatId)).toMatchObject({
    agentId: source.agentId,
    agentOwnershipEpoch: epoch,
    model: source.model,
    permissionMode: source.permissionMode,
    thinkingMode: source.thinkingMode,
    projectPath: source.projectPath,
  });
  expect(await client.getMessages(chatId)).toEqual(history);
  expect(fakeProviders.anthropic.requests()).toHaveLength(anthropicRequests);
  expect(await rejectionOf(client.reloadChat(chatId))).toMatchObject({
    response: { chatId, code: 'CHAT_RUNNING', retryable: true },
  });
  expect((await client.getMessages(chatId)).transcriptViewId).toBe(history.transcriptViewId);
}
