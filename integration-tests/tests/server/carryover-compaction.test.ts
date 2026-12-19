import { describe, expect, test } from 'bun:test';
import { appendFile, chmod, readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import type { AgentSettingsEnvelope } from '../../../contract/agent-integration.js';
import type {
  AgentHandoffCommandRequest,
  AgentHandoffCommandResponse,
} from '../../../contract/chat-command-contracts.js';
import { AssistantMessage, UserMessage } from '../../../contract/chat-types.js';
import {
  CARRYOVER_INJECTION_MAX_CHARS,
  createCarryoverTranscript,
} from '../../../contract/transcript-seed.js';
import { messagesOfType, userContents } from '../../support/chat-assertions.js';
import type { ConfiguredDirectTestAgent } from '../../support/garcon-client.js';
import {
  type IntegrationDirectories,
  type IntegrationFixture,
  withIntegrationFixture,
} from '../../support/integration-fixture.js';
import { waitForPersistedNativeSession } from '../../support/persisted-chat.js';
import { rejectionOf } from '../../support/promise-assertions.js';

const SUMMARY = 'Objective: ship the fix\n\n    Preserve the current verification plan.';
const SMALL_TURNS = Array.from({ length: 5 }, (_, index) => `turn-${index}`);

interface RecordedProviderRequest {
  readonly lastUserText: string;
  readonly body: {
    readonly messages?: readonly { readonly content: unknown }[];
  };
}

describe('agent switch compaction', () => {
  test('carries a small history in full and records why no compaction ran', async () => {
    await withIntegrationFixture('compaction-small-history', async (fixture) => {
      const source = fixture.directAgents.openAi;
      const target = fixture.directAgents.anthropic;
      const chatId = await seedDirectHistory(fixture, source, SMALL_TURNS);
      const sourceRequestCount = fixture.fakeProviders.openAi.requests().length;
      const targetCall = fixture.fakeProviders.anthropic.holdNext({
        model: target.provider.model,
      });
      const handoff = fixture.client.handoffDirectChat({
        chatId,
        content: 'carry on',
        agent: target,
      });

      const targetRequest = await targetCall.received;
      const seededInput = expectedCompleteInput(SMALL_TURNS, 'carry on');
      expect(targetRequest.lastUserText).toBe(seededInput);
      expect(requestConversation(targetRequest)).toEqual([seededInput]);
      expect(fixture.fakeProviders.openAi.requests()).toHaveLength(sourceRequestCount);
      expect(targetCall.releaseText('target answer')).toBeTrue();
      const accepted = await handoff;
      await fixture.client.waitForTurnTerminal(chatId, accepted.turnId);
      assertOneCompleteCarryoverNotice(
        await fixture.client.getMessages(chatId),
        'carry on',
      );

      await fixture.restartGarcon();
      assertOneCompleteCarryoverNotice(
        await fixture.client.getMessages(chatId),
        'carry on',
      );
    });
  }, 90_000);

  test('defers compaction through promptless switches, switching back, and restart until Send', async () => {
    await withIntegrationFixture('compaction-promptless-switches', async (fixture) => {
      const source = fixture.directAgents.openAi;
      const target = fixture.directAgents.anthropic;
      const turns = largeTurns(8);
      const chatId = await seedDirectHistory(fixture, source, turns);
      await enableCompaction(fixture, source);
      const sourceRequestCount = fixture.fakeProviders.openAi.requests().length;
      const assertNoGeneration = async () => {
        expect(fixture.fakeProviders.openAi.requests()).toHaveLength(sourceRequestCount);
        expect(fixture.fakeProviders.anthropic.requests()).toHaveLength(0);
        const transcript = await fixture.client.getMessages(chatId);
        expect(noticesTitled(transcript.messages, HANDOFF_SUMMARY_TITLE)).toEqual([]);
      };

      await commitPromptlessHandoff(fixture, chatId, target);
      await assertNoGeneration();
      await commitPromptlessHandoff(fixture, chatId, source);
      await assertNoGeneration();
      if (fixture.client.executorId !== 'local') {
        await fixture.client.put(
          `/api/v1/api-provider-assignments?executorId=local&apiProviderId=${source.provider.providerId}`,
          {},
        );
        await commitPromptlessHandoff(fixture, chatId, source, 'local');
        await assertNoGeneration();
        await commitPromptlessHandoff(fixture, chatId, source);
        await assertNoGeneration();
      }
      await commitPromptlessHandoff(fixture, chatId, target);
      await fixture.restartGarcon();
      await assertNoGeneration();
      const restored = await chatSummary(fixture, chatId);
      expect(restored.agentId).toBe(target.agentId);
      expect(restored.executorId ?? 'local').toBe(fixture.client.executorId);

      const prompt = 'Synthetic prompt written after choosing the final target';
      const compactionCall = fixture.fakeProviders.openAi.holdNext({ model: source.provider.model });
      const targetCall = fixture.fakeProviders.anthropic.holdNext({ model: target.provider.model });
      const accepted = await fixture.client.runDirectChat({ chatId, content: prompt, agent: target });
      const compactionRequest = await compactionCall.received;
      expect(compactionRequest.lastUserText).toContain(`Their next instruction is: ${prompt}`);
      expect(compactionRequest.lastUserText).toContain(
        `continued by ${target.agentId} using ${target.provider.model}`,
      );
      expect(compactionRequest.lastUserText).toContain(largeTurnMarker(turns.length - 1));
      expect(compactionCall.releaseText(`<summary>${SUMMARY}</summary>`)).toBeTrue();
      const targetRequest = await targetCall.received;
      expect(targetRequest.lastUserText).toContain(SUMMARY);
      expect(targetRequest.lastUserText.endsWith(prompt)).toBeTrue();
      expect(targetCall.releaseText('Synthetic destination answer')).toBeTrue();
      const terminal = await fixture.client.waitForTurnTerminal(chatId, accepted.turnId);
      expect(terminal.type).toBe('agent-run-finished');
      expect(fixture.fakeProviders.openAi.requests()).toHaveLength(sourceRequestCount + 1);
      expect(fixture.fakeProviders.anthropic.requests()).toHaveLength(1);
      assertOneHandoffNotice(await fixture.client.getMessages(chatId), SUMMARY, prompt);
    });
  }, 120_000);

  test('makes room for the summary when three recent turns nearly fill the fresh session', async () => {
    await withIntegrationFixture('compaction-recent-budget', async (fixture) => {
      const source = fixture.directAgents.openAi;
      const target = fixture.directAgents.anthropic;
      const turns = [...largeTurns(1), ...['earlier', 'middle', 'latest'].map(
        (label) => `${label} ${'&'.repeat(8_000)}`,
      )];
      const chatId = await seedDirectHistory(fixture, source, turns);
      await enableCompaction(fixture, source);
      await commitPromptlessHandoff(fixture, chatId, target);
      const compactor = fixture.fakeProviders.openAi.holdNext({ model: source.provider.model });
      const destination = fixture.fakeProviders.anthropic.holdNext({ model: target.provider.model });
      const prompt = 'continue after correction';
      const accepted = await fixture.client.runDirectChat({ chatId, content: prompt, agent: target });
      const request = (await compactor.received).lastUserText;
      const [older, recent] = request.split('<recent-context>');
      expect(older).toContain('earlier &amp;');
      expect(recent).toContain('middle &amp;');
      expect(recent).toContain('latest &amp;');
      const summary = `Decision: ${'&'.repeat(3_000)}`;
      expect(compactor.releaseText(`<summary>${summary}</summary>`)).toBeTrue();
      const seeded = (await destination.received).lastUserText;
      expect(seeded).toBe(expectedCompactedInput(turns.slice(-2), summary, prompt));
      expect(seeded.length - prompt.length).toBeLessThanOrEqual(CARRYOVER_INJECTION_MAX_CHARS);
      expect(destination.releaseText('done')).toBeTrue();
      await fixture.client.waitForTurnTerminal(chatId, accepted.turnId);
      assertOneHandoffNotice(await fixture.client.getMessages(chatId), summary, prompt);
    });
  }, 120_000);

  test('reports missing compaction configuration on Send without reverting a promptless selection', async () => {
    await withIntegrationFixture('compaction-promptless-disabled', async (fixture) => {
      const source = fixture.directAgents.openAi;
      const target = fixture.directAgents.anthropic;
      const chatId = await seedDirectHistory(fixture, source, largeTurns(8));
      const sourceRequestCount = fixture.fakeProviders.openAi.requests().length;
      const selected = await commitPromptlessHandoff(fixture, chatId, target);
      expect(fixture.fakeProviders.openAi.requests()).toHaveLength(sourceRequestCount);
      expect(fixture.fakeProviders.anthropic.requests()).toHaveLength(0);

      const accepted = await fixture.client.runDirectChat({
        chatId,
        content: 'Synthetic deferred failure',
        agent: target,
      });
      const terminal = await fixture.client.waitForTurnTerminal(chatId, accepted.turnId);
      expect(terminal).toMatchObject({
        type: 'agent-run-failed',
        error: expect.stringContaining('Enable agent-switch compaction in Settings'),
      });
      expect(await chatSummary(fixture, chatId)).toMatchObject({
        agentId: target.agentId,
        agentOwnershipEpoch: selected.chat.agentOwnershipEpoch,
      });
      expect(fixture.fakeProviders.openAi.requests()).toHaveLength(sourceRequestCount);
      expect(fixture.fakeProviders.anthropic.requests()).toHaveLength(0);

      await commitPromptlessHandoff(fixture, chatId, source);
      expect(fixture.fakeProviders.openAi.requests()).toHaveLength(sourceRequestCount);
    });
  }, 90_000);

  test('retries one invalid result from the original history at a smaller budget', async () => {
    await withIntegrationFixture('compaction-retry', async (fixture) => {
      const source = fixture.directAgents.openAi;
      const target = fixture.directAgents.anthropic;
      const turns = largeTurns(12);
      const chatId = await seedDirectHistory(fixture, source, turns);
      await enableCompaction(fixture, source);
      const firstCall = fixture.fakeProviders.openAi.holdNext({ model: source.provider.model });
      const secondCall = fixture.fakeProviders.openAi.holdNext({ model: source.provider.model });
      const targetCall = fixture.fakeProviders.anthropic.holdNext({ model: target.provider.model });
      const handoff = fixture.client.handoffDirectChat({
        chatId,
        content: 'carry on after retry',
        agent: target,
      });

      const firstPrompt = (await firstCall.received).lastUserText;
      expect(firstPrompt).toContain(largeTurnMarker(0));
      expect(firstPrompt).toContain(largeTurnMarker(turns.length - 1));
      expect(firstPrompt).toContain('<recent-context>');
      expect(firstCall.releaseText('malformed summary')).toBeTrue();

      const secondPrompt = (await secondCall.received).lastUserText;
      expect(secondPrompt.length).toBeLessThan(firstPrompt.length);
      expect(secondPrompt).toContain(largeTurnMarker(0));
      expect(secondPrompt).toContain(largeTurnMarker(turns.length - 1));
      expect(secondPrompt).toContain('<recent-context>');
      expect(secondCall.releaseText(`<summary>${SUMMARY}</summary>`)).toBeTrue();

      const targetRequest = await targetCall.received;
      const seededInput = expectedCompactedInput(turns, SUMMARY, 'carry on after retry');
      expect(targetRequest.lastUserText).toBe(seededInput);
      expect(requestConversation(targetRequest)).toEqual([seededInput]);
      expect(targetCall.releaseText('target answer')).toBeTrue();
      const accepted = await handoff;
      await fixture.client.waitForTurnTerminal(chatId, accepted.turnId);
      assertOneHandoffNotice(
        await fixture.client.getMessages(chatId),
        SUMMARY,
        'carry on after retry',
      );
    });
  }, 120_000);

  test('requests a shorter summary with identical evidence when XML escaping exceeds the carryover budget', async () => {
    await withIntegrationFixture('compaction-oversized-summary', async (fixture) => {
      const source = fixture.directAgents.openAi;
      const target = fixture.directAgents.anthropic;
      const turns = largeTurns(12);
      const chatId = await seedDirectHistory(fixture, source, turns);
      await enableCompaction(fixture, source);
      const first = fixture.fakeProviders.openAi.holdNext({ model: source.provider.model });
      const retry = fixture.fakeProviders.openAi.holdNext({ model: source.provider.model });
      const destination = fixture.fakeProviders.anthropic.holdNext({ model: target.provider.model });
      const prompt = 'resume verification';
      const handoff = fixture.client.handoffDirectChat({ chatId, content: prompt, agent: target });

      const request = (await first.received).lastUserText;
      expect(request).toContain('under 8000 characters');
      expect(first.releaseText(`<summary>${'&'.repeat(42_000)}</summary>`)).toBeTrue();
      const retried = (await retry.received).lastUserText;
      expect(retried).toBe(request.replace('under 8000 characters', 'under 4000 characters'));
      expect(retry.releaseText(`<summary>${SUMMARY}</summary>`)).toBeTrue();
      expect((await destination.received).lastUserText).toBe(expectedCompactedInput(turns, SUMMARY, prompt));
      expect(destination.releaseText('verified')).toBeTrue();
      const accepted = await handoff;
      await fixture.client.waitForTurnTerminal(chatId, accepted.turnId);
      assertOneHandoffNotice(await fixture.client.getMessages(chatId), SUMMARY, prompt);
    });
  }, 120_000);

  test('requires compaction for a large history and succeeds after it is enabled', async () => {
    await withIntegrationFixture('compaction-required', async (fixture) => {
      const source = fixture.directAgents.openAi;
      const target = fixture.directAgents.anthropic;
      const turns = largeTurns(8);
      const chatId = await seedDirectHistory(fixture, source, turns);
      const before = await chatSummary(fixture, chatId);
      const beforeMessages = await fixture.client.getMessages(chatId, { limit: 200 });
      const beforeControl = await fixture.client.getExecutionControl(chatId);
      const targetRequestCount = fixture.fakeProviders.anthropic.requests().length;

      expect(await rejectionOf(fixture.client.handoffDirectChat({
        chatId,
        content: 'compaction required',
        agent: target,
      }))).toMatchObject({
        status: 422,
        body: {
          errorCode: 'CARRYOVER_COMPACTION_REQUIRED',
          error: expect.stringContaining('Enable agent-switch compaction in Settings'),
        },
      });

      expect(await chatSummary(fixture, chatId)).toEqual(before);
      expect(await fixture.client.getExecutionControl(chatId)).toEqual(beforeControl);
      expect((await fixture.client.getMessages(chatId, { limit: 200 })).messages)
        .toEqual(beforeMessages.messages);
      expect(fixture.fakeProviders.anthropic.requests()).toHaveLength(targetRequestCount);

      await enableCompaction(fixture, source);
      const compactionCall = fixture.fakeProviders.openAi.holdNext({ model: source.provider.model });
      const targetCall = fixture.fakeProviders.anthropic.holdNext({ model: target.provider.model });
      const handoff = fixture.client.handoffDirectChat({
        chatId,
        content: 'compaction required',
        agent: target,
      });
      const compactionRequest = await compactionCall.received;
      expect(compactionRequest.lastUserText).toContain(largeTurnMarker(turns.length - 1));
      expect(compactionCall.releaseText(`<summary>${SUMMARY}</summary>`)).toBeTrue();
      await targetCall.received;
      expect(targetCall.releaseText('target answer')).toBeTrue();
      const accepted = await handoff;
      await fixture.client.waitForTurnTerminal(chatId, accepted.turnId);
      expect((await chatSummary(fixture, chatId)).agentId).toBe(target.agentId);
    });
  }, 120_000);

  test('stops after two provider failures without changing ownership or transcript', async () => {
    await withIntegrationFixture('compaction-double-failure', async (fixture) => {
      const source = fixture.directAgents.openAi;
      const target = fixture.directAgents.anthropic;
      const chatId = await seedDirectHistory(fixture, source, largeTurns(8));
      await enableCompaction(fixture, source);
      const before = await chatSummary(fixture, chatId);
      const beforeMessages = await fixture.client.getMessages(chatId, { limit: 200 });
      const beforeControl = await fixture.client.getExecutionControl(chatId);
      const sourceRequestCount = fixture.fakeProviders.openAi.requests().length;
      const targetRequestCount = fixture.fakeProviders.anthropic.requests().length;
      fixture.fakeProviders.openAi.failNextHttp(
        { model: source.provider.model },
        503,
        'synthetic first compaction failure',
      );
      fixture.fakeProviders.openAi.failNextHttp(
        { model: source.provider.model },
        503,
        'synthetic second compaction failure',
      );

      expect(await rejectionOf(fixture.client.handoffDirectChat({
        chatId,
        content: 'must fail closed',
        agent: target,
      }))).toMatchObject({
        status: 502,
        body: {
          errorCode: 'CARRYOVER_COMPACTION_FAILED',
          error: expect.stringContaining('failed after two attempts'),
        },
      });

      expect(fixture.fakeProviders.openAi.requests()).toHaveLength(sourceRequestCount + 2);
      expect(fixture.fakeProviders.anthropic.requests()).toHaveLength(targetRequestCount);
      expect(await chatSummary(fixture, chatId)).toEqual(before);
      expect(await fixture.client.getExecutionControl(chatId)).toEqual(beforeControl);
      expect((await fixture.client.getMessages(chatId, { limit: 200 })).messages)
        .toEqual(beforeMessages.messages);
      expect(noticesTitled(beforeMessages.messages, HANDOFF_SUMMARY_TITLE)).toEqual([]);
    });
  }, 120_000);

  test('does not retry when a held compaction is cancelled', async () => {
    await withIntegrationFixture('compaction-stop-before-launch', async (fixture) => {
      const source = fixture.directAgents.openAi;
      const target = fixture.directAgents.anthropic;
      const chatId = await seedDirectHistory(fixture, source, largeTurns(8));
      await enableCompaction(fixture, source);
      const before = await chatSummary(fixture, chatId);
      const beforeMessages = await fixture.client.getMessages(chatId, { limit: 200 });
      const sourceRequestCount = fixture.fakeProviders.openAi.requests().length;
      const targetRequestCount = fixture.fakeProviders.anthropic.requests().length;
      const compactionCall = fixture.fakeProviders.openAi.holdNext({ model: source.provider.model });
      const handoff = fixture.client.handoffDirectChat({
        chatId,
        content: 'stop-before-provider-start',
        agent: target,
      });
      const handoffResult = handoff.then(
        (value) => ({ value, error: null }),
        (error: unknown) => ({ value: null, error }),
      );
      await compactionCall.received;
      const compactionAborted = compactionCall.expectAbort();

      const stopped = await fixture.client.stopChat({
        chatId,
        clientRequestId: crypto.randomUUID(),
      });

      expect(stopped.outcome).toBe('already-idle');
      await compactionAborted;
      expect((await handoffResult).error).toBeInstanceOf(Error);
      expect(fixture.fakeProviders.openAi.requests()).toHaveLength(sourceRequestCount + 1);
      expect(fixture.fakeProviders.anthropic.requests()).toHaveLength(targetRequestCount);
      expect(await chatSummary(fixture, chatId)).toEqual(before);
      expect((await fixture.client.getMessages(chatId, { limit: 200 })).messages)
        .toEqual(beforeMessages.messages);
    });
  }, 120_000);

  test('retries an oversized summary of one dense turn and strips its excerpt on Reload', async () => {
    await withIntegrationFixture('compaction-dense-turn', async (fixture) => {
      const { client, dirs, executionDirs } = fixture;
      const claude = (await client.listAgentCatalog()).agents.find((agent) => agent.id === 'claude');
      if (!claude) throw new Error('Claude integration is required.');
      const original = 'check the latest results';
      const chatId = await seedClaudeHistory(fixture, claude, [original]);
      const binding = await waitForPersistedNativeSession({ directories: dirs, chatId, agentId: 'claude' });
      const path = binding.nativeSession?.value.path;
      if (typeof path !== 'string') throw new Error('Claude native transcript path is missing.');
      const replies = Array.from({ length: 10 }, (_, index) => JSON.stringify({
        type: 'assistant',
        sessionId: binding.agentSessionId,
        uuid: crypto.randomUUID(),
        cwd: executionDirs.project,
        timestamp: new Date(Date.UTC(2099, 0, 1, 0, 0, index)).toISOString(),
        message: { role: 'assistant', content: [{ type: 'text', text: `Result ${index} ${'\u2705,'.repeat(3_900)}` }] },
      }));
      await appendFile(path, `${replies.join('\n')}\n`);
      await client.reloadChat(chatId);

      const compactor = fixture.directAgents.openAi;
      const agent = fixture.directAgents.anthropic;
      await enableCompaction(fixture, compactor);
      const first = fixture.fakeProviders.openAi.holdNext({ model: compactor.provider.model });
      const retry = fixture.fakeProviders.openAi.holdNext({ model: compactor.provider.model });
      const target = fixture.fakeProviders.anthropic.holdNext({ model: agent.provider.model });
      const content = 'continue verification';
      const handoff = client.handoffDirectChat({ chatId, content, agent });
      const request = (await first.received).lastUserText;
      expect(request).not.toContain('<recent-context>');
      expect(request).toContain('Result 0 ');
      expect(request).toContain('Result 9 ');
      expect(first.releaseText(`<summary>${'x'.repeat(65_537)}</summary>`)).toBeTrue();
      expect((await retry.received).lastUserText).toBe(request.replace('under 8000 characters', 'under 4000 characters'));
      expect(retry.releaseText(`<summary>${SUMMARY}</summary>`)).toBeTrue();
      const seeded = (await target.received).lastUserText;
      expect(seeded).toContain('<earlier-turns-truncated/>');
      expect(seeded).toContain(original);
      expect(seeded).not.toContain('Result 0 ');
      expect(seeded).toContain('Result 9 ');
      expect(target.releaseText('verified')).toBeTrue();
      await client.waitForTurnTerminal(chatId, (await handoff).turnId);
      assertOneHandoffNotice(await client.getMessages(chatId), SUMMARY, content);
      const reloaded = await client.reloadChat(chatId);
      expect(userContents(reloaded.messages)).toEqual([original, content]);
    }, fakeClaudeOptions({}));
  }, 120_000);

  test('compacts a large native-to-Direct handoff', async () => {
    const environment: Record<string, string> = {};
    await withIntegrationFixture('compaction-native-to-direct', async (fixture) => {
      const claude = (await fixture.client.listAgentCatalog()).agents.find(
        (agent) => agent.id === 'claude',
      );
      if (!claude) throw new Error('Claude integration is required.');
      const turns = largeTurns(20);
      const chatId = await seedClaudeHistory(fixture, claude, turns);
      const compactor = fixture.directAgents.anthropic;
      const target = fixture.directAgents.openAi;
      await enableCompaction(fixture, compactor);
      const compactionCall = fixture.fakeProviders.anthropic.holdNext({
        model: compactor.provider.model,
      });
      const targetCall = fixture.fakeProviders.openAi.holdNext({ model: target.provider.model });
      const handoff = fixture.client.handoffDirectChat({
        chatId,
        content: 'native to direct',
        agent: target,
      });

      const compactionRequest = await compactionCall.received;
      expect(compactionRequest.lastUserText).toContain(largeTurnMarker(turns.length - 1));
      expect(compactionCall.releaseText(`<summary>${SUMMARY}</summary>`)).toBeTrue();
      const targetRequest = await targetCall.received;
      expect(targetRequest.lastUserText).toBe(
        expectedCompactedInput(turns, SUMMARY, 'native to direct'),
      );
      expect(targetCall.releaseText('direct target answer')).toBeTrue();
      const accepted = await handoff;
      await fixture.client.waitForTurnTerminal(chatId, accepted.turnId);
      assertOneHandoffNotice(await fixture.client.getMessages(chatId), SUMMARY, 'native to direct');
    }, fakeClaudeOptions(environment));
  }, 120_000);

  test('compacts a large Direct-to-native handoff', async () => {
    const environment: Record<string, string> = {};
    await withIntegrationFixture('compaction-direct-to-native', async (fixture) => {
      const claude = (await fixture.client.listAgentCatalog()).agents.find(
        (agent) => agent.id === 'claude',
      );
      if (!claude) throw new Error('Claude integration is required.');
      const source = fixture.directAgents.openAi;
      const compactor = fixture.directAgents.anthropic;
      const turns = largeTurns(8);
      const chatId = await seedDirectHistory(fixture, source, turns);
      await enableCompaction(fixture, compactor);
      const current = await chatSummary(fixture, chatId);
      const compactionCall = fixture.fakeProviders.anthropic.holdNext({
        model: compactor.provider.model,
      });
      const handoff = fixture.client.runChat({
        clientRequestId: crypto.randomUUID(),
        clientMessageId: crypto.randomUUID(),
        chatId,
        command: 'direct to native',
        handoff: {
          expectedAgentOwnershipEpoch: current.agentOwnershipEpoch,
          target: {
            agentId: claude.id,
            model: claude.defaultModel,
            permissionMode: 'default',
            thinkingMode: 'none',
            agentSettings: claude.defaultSettings,
          },
        },
      });

      const compactionRequest = await compactionCall.received;
      expect(compactionRequest.lastUserText).toContain(largeTurnMarker(turns.length - 1));
      expect(compactionCall.releaseText(`<summary>${SUMMARY}</summary>`)).toBeTrue();
      const accepted = await handoff;
      await fixture.client.waitForTurnTerminal(chatId, accepted.turnId);
      expect(await currentClaudeUserInput(fixture.dirs, chatId)).toBe(
        expectedCompactedInput(turns, SUMMARY, 'direct to native'),
      );
      assertOneHandoffNotice(await fixture.client.getMessages(chatId), SUMMARY, 'direct to native');
    }, fakeClaudeOptions(environment));
  }, 120_000);
});

async function commitPromptlessHandoff(
  fixture: IntegrationFixture,
  chatId: string,
  agent: ConfiguredDirectTestAgent,
  executorId = fixture.client.executorId,
): Promise<AgentHandoffCommandResponse> {
  const before = await chatSummary(fixture, chatId);
  const request = {
    chatId,
    clientRequestId: crypto.randomUUID(),
    handoff: {
      expectedAgentOwnershipEpoch: before.agentOwnershipEpoch,
      target: {
        executorId,
        agentId: agent.agentId,
        model: agent.provider.model,
        projectPath: executorId === 'local' ? fixture.dirs.project : fixture.executionDirs.project,
        apiProviderId: agent.provider.providerId,
        modelEndpointId: agent.provider.endpointId,
        permissionMode: 'default',
        thinkingMode: 'none',
        agentSettings: agent.agentSettings,
      },
    },
  } satisfies AgentHandoffCommandRequest;
  const response = await fixture.client.post<AgentHandoffCommandResponse>(
    '/api/v1/chats/agent-handoff',
    request,
  );
  expect(response.chat).toMatchObject({ agentId: agent.agentId, model: agent.provider.model });
  expect(response.chat.executorId ?? 'local').toBe(executorId);
  expect(response.chat.agentOwnershipEpoch).not.toBe(before.agentOwnershipEpoch);
  expect(response).not.toHaveProperty('turnId');
  return response;
}

async function seedDirectHistory(
  fixture: IntegrationFixture,
  agent: ConfiguredDirectTestAgent,
  turns: readonly string[],
): Promise<string> {
  const [first, ...rest] = turns;
  if (!first) throw new Error('At least one turn is required.');
  const chatId = fixture.newChatId();
  const started = await fixture.client.startDirectChat({
    chatId,
    content: first,
    projectPath: fixture.dirs.project,
    agent,
  });
  await fixture.client.waitForTurnTerminal(chatId, started.turnId);
  for (const content of rest) {
    const accepted = await fixture.client.runDirectChat({ chatId, content, agent });
    await fixture.client.waitForTurnTerminal(chatId, accepted.turnId);
  }
  return chatId;
}

async function seedClaudeHistory(
  fixture: IntegrationFixture,
  claude: {
    readonly id: string;
    readonly defaultModel: string;
    readonly defaultSettings: AgentSettingsEnvelope;
  },
  turns: readonly string[],
): Promise<string> {
  const [first, ...rest] = turns;
  if (!first) throw new Error('At least one turn is required.');
  const chatId = fixture.newChatId();
  const started = await fixture.client.startChat({
    origin: 'interactive',
    clientRequestId: crypto.randomUUID(),
    clientMessageId: crypto.randomUUID(),
    chatId,
    agentId: claude.id,
    projectPath: fixture.dirs.project,
    model: claude.defaultModel,
    permissionMode: 'default',
    thinkingMode: 'none',
    agentSettings: claude.defaultSettings,
    command: first,
  });
  await fixture.client.waitForTurnTerminal(chatId, started.turnId);
  for (const command of rest) {
    const accepted = await fixture.client.runChat({
      clientRequestId: crypto.randomUUID(),
      clientMessageId: crypto.randomUUID(),
      chatId,
      command,
      model: claude.defaultModel,
      permissionMode: 'default',
      thinkingMode: 'none',
      agentSettings: claude.defaultSettings,
    });
    await fixture.client.waitForTurnTerminal(chatId, accepted.turnId);
  }
  return chatId;
}

function enableCompaction(
  fixture: IntegrationFixture,
  agent: ConfiguredDirectTestAgent,
): Promise<unknown> {
  return fixture.client.updateSettings({
    ui: {
      agentSwitchCompaction: {
        executorId: fixture.client.executorId,
        enabled: true,
        contextWindowTokens: 200_000,
        agentId: agent.agentId,
        model: agent.provider.model,
        apiProviderId: agent.provider.providerId,
        modelEndpointId: agent.provider.endpointId,
        modelProtocol: agent.provider.protocol,
        thinkingMode: 'none',
      },
    },
  });
}

function largeTurns(count: number): string[] {
  return Array.from({ length: count }, (_, index) => (
    `synthetic-large-turn-${index}-${'界'.repeat(8_000)}`
  ));
}

function largeTurnMarker(index: number): string {
  return `synthetic-large-turn-${index}-`;
}

function sourceConversation(turns: readonly string[]) {
  return turns.flatMap((content) => [
    new UserMessage('2026-01-01T00:00:00.000Z', content),
    new AssistantMessage('2026-01-01T00:00:00.001Z', `echo:${content}`),
  ]);
}

function expectedCompleteInput(turns: readonly string[], prompt: string): string {
  return `${createCarryoverTranscript(sourceConversation(turns), 0)!.prefix}${prompt}`;
}

function expectedCompactedInput(
  turns: readonly string[],
  summary: string,
  prompt: string,
): string {
  return `${createCarryoverTranscript(
    sourceConversation(turns).slice(-6),
    CARRYOVER_INJECTION_MAX_CHARS,
    { summary },
  )!.prefix}${prompt}`;
}

function requestConversation(request: RecordedProviderRequest): string[] {
  return (request.body.messages ?? []).map((message) => messageText(message.content));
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

const HANDOFF_SUMMARY_TITLE = 'Handoff summary';
const COMPLETE_CARRYOVER_TITLE = 'History carried without compaction';
const COMPLETE_CARRYOVER_CONTENT = 'Earlier chat history was small enough to carry over as context.';

function noticesTitled(messages: Parameters<typeof messagesOfType>[0], title: string) {
  return messagesOfType(messages, 'transcript-notice')
    .filter((message) => message.title === title);
}

function assertOneCompleteCarryoverNotice(
  page: Awaited<ReturnType<IntegrationFixture['client']['getMessages']>>,
  prompt: string,
): void {
  assertExclusiveCarryoverNotice(
    page,
    {
      title: COMPLETE_CARRYOVER_TITLE,
      content: COMPLETE_CARRYOVER_CONTENT,
      detail: undefined,
    },
    HANDOFF_SUMMARY_TITLE,
    prompt,
  );
}

function assertOneHandoffNotice(
  page: Awaited<ReturnType<IntegrationFixture['client']['getMessages']>>,
  summary: string,
  prompt: string,
): void {
  assertExclusiveCarryoverNotice(
    page,
    { title: HANDOFF_SUMMARY_TITLE, content: summary },
    COMPLETE_CARRYOVER_TITLE,
    prompt,
  );
}

function assertExclusiveCarryoverNotice(
  page: Awaited<ReturnType<IntegrationFixture['client']['getMessages']>>,
  expected: {
    readonly title: string;
    readonly content: string;
    readonly detail?: undefined;
  },
  absentTitle: string,
  prompt: string,
): void {
  expect(noticesTitled(page.messages, expected.title)).toEqual([
    expect.objectContaining(expected),
  ]);
  expect(noticesTitled(page.messages, absentTitle)).toEqual([]);
  const input = page.messages.find((entry) => (
    entry.message.type === 'user-message' && entry.message.content === prompt
  ));
  const notice = page.messages.find((entry) => (
    entry.message.type === 'transcript-notice' && entry.message.title === expected.title
  ));
  if (!input || !notice) throw new Error('Handoff input or carryover notice is missing.');
  expect(input.ordinal).toBeLessThan(notice.ordinal);
}

async function chatSummary(fixture: IntegrationFixture, chatId: string) {
  const chat = (await fixture.client.listChats()).sessions.find((candidate) => candidate.id === chatId);
  if (!chat) throw new Error(`Chat ${chatId} disappeared.`);
  return chat;
}

function fakeClaudeOptions(environment: Record<string, string>) {
  return {
    serverEnvironment: environment,
    async prepareWorkspace(directories: IntegrationDirectories) {
      const fakeModule = fileURLToPath(
        new URL('../../support/fake-claude-cli.ts', import.meta.url),
      );
      const binaryPath = join(directories.root, 'claude');
      await writeFile(
        binaryPath,
        `#!${process.execPath}\nimport ${JSON.stringify(pathToFileURL(fakeModule).href)};\n`,
      );
      await chmod(binaryPath, 0o755);
      environment.CLAUDE_BINARY = binaryPath;
      environment.CLAUDE_CONFIG_DIR = join(directories.home, '.claude-integration');
      environment.ANTHROPIC_API_KEY = 'integration-fake-claude-key';
    },
  };
}

async function currentClaudeUserInput(
  directories: IntegrationDirectories,
  chatId: string,
): Promise<string> {
  const chat = await waitForPersistedNativeSession({ directories, chatId, agentId: 'claude' });
  const path = chat.nativeSession?.value.path;
  if (typeof path !== 'string') throw new Error('Claude native transcript path is missing.');
  const records = (await readFile(path, 'utf8'))
    .split('\n')
    .filter(Boolean)
    .map((line) => JSON.parse(line) as Record<string, unknown>);
  const user = records.find((record) => record.type === 'user');
  const message = user?.message;
  if (!message || typeof message !== 'object' || Array.isArray(message)) {
    throw new Error('Claude native user record is missing.');
  }
  const content = (message as Record<string, unknown>).content;
  if (typeof content !== 'string') throw new Error('Claude native user content is invalid.');
  return content;
}
