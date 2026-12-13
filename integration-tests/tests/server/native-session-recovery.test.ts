import { expect, test } from 'bun:test';
import { readFile, rm, writeFile } from 'node:fs/promises';
import { type AgentHandoffCommandResponse, parseNativeSessionStatus } from '../../../contract/chat-command-contracts.js';
import type { ChatDetailsResponse } from '../../../contract/chat-details.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { expectedCarriedInput } from '../../support/carried-context.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import { probeTranscriptLedger, transcriptLedgerPath } from '../../support/transcript-ledger-probe.js';

function directSessionPath(details: ChatDetailsResponse): string {
  if (details.transcriptSource?.kind !== 'filesystem-path') {
    throw new Error(`Chat ${details.chatId} has no Direct filesystem source.`);
  }
  return details.transcriptSource.value;
}

test('recovers a missing native session in place', async () => {
  await withIntegrationFixture('fresh-session', async (fixture) => {
    const chatId = fixture.newChatId();
    const agent = fixture.directAgents.openAi;
    const status = async () => parseNativeSessionStatus(
      await fixture.client.post<unknown>('/api/v1/chats/native-session-status', { chatId }),
    );
    const details = () => fixture.client.get<ChatDetailsResponse>(`/api/v1/chats/details?chatId=${chatId}`);
    const ledger = transcriptLedgerPath(fixture.dirs.workspace, chatId);
    const start = await fixture.client.startDirectChat({
      chatId, agent, projectPath: fixture.dirs.project, content: 'prior input',
    });
    expect((await fixture.client.waitForTurnTerminal(chatId, start.turnId)).type).toBe('agent-run-finished');
    const previous = await details();
    const before = (await fixture.client.listChats()).sessions.find((chat) => chat.id === chatId);
    if (!before) throw new Error('Missing synthetic chat');
    const page = await fixture.client.getMessages(chatId);
    const rows = probeTranscriptLedger(ledger);
    const file = directSessionPath(previous);
    const bytes = await readFile(file);
    await fixture.restartGarcon({ beforeStart: () => rm(file) });
    expect((await fixture.client.getMessages(chatId, { purpose: 'activation' })).messages).toEqual(page.messages);
    const { availability, binding } = await status();
    expect(availability).toBe('missing');
    if (!binding) throw new Error('Expected established binding');
    await writeFile(file, 'invalid header\n');
    expect((await status()).availability).toBe('unknown');
    await writeFile(file, bytes);
    expect((await status()).availability).toBe('present');
    await rm(file);
    expect((await status()).availability).toBe('missing');
    const count = fixture.fakeProviders.openAi.requests().length;
    const recover = (extra: Record<string, unknown> = {}) => fixture.client.post<AgentHandoffCommandResponse>(
      '/api/v1/chats/fresh-session', { chatId, clientRequestId: crypto.randomUUID(), binding, ...extra },
    );
    const stale = { status: 409, body: { errorCode: 'STALE_CHAT_OWNERSHIP' } };
    const invalid = { status: 400, body: { errorCode: 'VALIDATION_FAILED' } };
    const busy = { status: 409, body: { errorCode: 'AGENT_HANDOFF_REQUIRES_IDLE' } };
    for (const change of [
      { agentOwnershipEpoch: 'stale' },
      { transcriptViewId: 'wrong' },
      { sessionOrdinal: binding.sessionOrdinal + 1 },
    ]) {
      expect(await rejectionOf(recover({ binding: { ...binding, ...change } }))).toMatchObject(stale);
    }
    expect(await rejectionOf(fixture.client.post('/api/v1/chats/agent-handoff', {
      chatId, clientRequestId: crypto.randomUUID(),
      handoff: {
        expectedAgentOwnershipEpoch: binding.agentOwnershipEpoch,
        target: {
          executorId: fixture.client.executorId, agentId: agent.agentId, model: agent.provider.model,
          apiProviderId: agent.provider.providerId, modelEndpointId: agent.provider.endpointId,
          modelProtocol: agent.provider.protocol, agentSettings: agent.agentSettings,
        },
      },
    }))).toMatchObject(invalid);
    expect(await rejectionOf(recover({ handoff: {} }))).toMatchObject(invalid);
    expect(await rejectionOf(recover({ command: 'forbidden' }))).toMatchObject(invalid);
    const { chat } = await recover();
    expect(chat.agentOwnershipEpoch).not.toBe(before.agentOwnershipEpoch);
    for (const field of [
      'id', 'parentChatId', 'executorId', 'agentId', 'model', 'apiProviderId', 'modelEndpointId',
      'modelProtocol', 'permissionMode', 'thinkingMode', 'projectPath', 'agentSettings', 'tags', 'title',
    ] as const) expect(chat[field]).toEqual(before[field]);
    expect((await details()).agentSessionId).toBeNull();
    expect((await status()).binding).toBeNull();
    expect(await rejectionOf(recover())).toMatchObject(stale);
    expect(fixture.fakeProviders.openAi.requests()).toHaveLength(count);
    await fixture.restartGarcon();
    expect((await fixture.client.getMessages(chatId)).transcriptViewId).toBe(page.transcriptViewId);
    expect(probeTranscriptLedger(ledger)).toEqual([...rows, expect.objectContaining({
      kind: 'agent-switch',
      value: expect.objectContaining({ fromAgentId: agent.agentId, toAgentId: agent.agentId }),
    })]);
    const next = await fixture.client.runDirectChat({ chatId, agent, content: 'new input' });
    expect((await fixture.client.waitForTurnTerminal(chatId, next.turnId)).type).toBe('agent-run-finished');
    expect((await details()).agentSessionId).not.toBe(previous.agentSessionId);
    expect(fixture.fakeProviders.openAi.requests().at(-1)?.body.messages.map(({ content }) => content))
      .toEqual([expectedCarriedInput(['prior input', 'echo:prior input'], 'new input')]);
    expect(await rejectionOf(recover())).toMatchObject(stale);
    const current = await status();
    expect(current.availability).toBe('present');
    const held = fixture.fakeProviders.openAi.holdNext({ lastUserText: 'active input' });
    const active = await fixture.client.runDirectChat({ chatId, agent, content: 'active input' });
    await held.received;
    let entryId: string;
    try {
      expect(await rejectionOf(recover({ binding: current.binding }))).toMatchObject(busy);
      const queued = await fixture.client.enqueue({ chatId, clientRequestId: crypto.randomUUID(), content: 'queued' });
      entryId = queued.entryId;
      expect((await fixture.client.pauseQueue(chatId)).control.queue.pause).not.toBeNull();
    } finally {
      held.releaseEcho();
    }
    expect((await fixture.client.waitForTurnTerminal(chatId, active.turnId)).type).toBe('agent-run-finished');
    const paused = await status();
    expect(paused.binding).not.toBeNull();
    expect(await rejectionOf(recover({ binding: paused.binding }))).toMatchObject(busy);
    await fixture.client.deleteQueued({ chatId, clientRequestId: crypto.randomUUID(), entryId });
    const healthy = await status();
    expect(healthy.availability).toBe('present');
    const healthyFile = directSessionPath(await details());
    const healthyBytes = await readFile(healthyFile);
    const requests = fixture.fakeProviders.openAi.requests().length;
    const manual = await recover({ binding: healthy.binding });
    expect(manual.chat.id).toBe(chatId);
    expect(manual.chat.agentOwnershipEpoch).not.toBe(chat.agentOwnershipEpoch);
    expect(await readFile(healthyFile)).toEqual(healthyBytes);
    expect(fixture.fakeProviders.openAi.requests()).toHaveLength(requests);
  });
}, 90_000);
