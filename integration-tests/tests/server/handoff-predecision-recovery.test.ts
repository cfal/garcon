import { expect, test } from 'bun:test';
import { withTimeout } from '../../support/deferred.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { probeTranscriptLedger, transcriptLedgerPath } from '../../support/transcript-ledger-probe.js';

test('[TLV5-HANDOFF.03-SERVER-01] restores the source after a crash during predecision planning', async () => {
  await withIntegrationFixture('handoff-predecision-recovery', async fixture => {
    const source = fixture.directAgents.openAi;
    const target = fixture.directAgents.anthropic;
    const chatId = fixture.newChatId();
    const payload = '\u754c'.repeat(8_000);
    const first = await fixture.client.startDirectChat({
      chatId,
      content: `Synthetic source input 0: ${payload}`,
      projectPath: fixture.executionDirs.project,
      agent: source,
    });
    expect((await fixture.client.waitForTurnTerminal(chatId, first.turnId)).type).toBe('agent-run-finished');
    for (let index = 1; index < 8; index += 1) {
      const turn = await fixture.client.runDirectChat({
        chatId, content: `Synthetic source input ${index}: ${payload}`, agent: source,
      });
      expect((await fixture.client.waitForTurnTerminal(chatId, turn.turnId)).type).toBe('agent-run-finished');
    }

    const before = (await fixture.client.listChats()).sessions.find(chat => chat.id === chatId);
    const epoch = before?.agentOwnershipEpoch;
    if (!epoch) throw new Error('Missing source ownership epoch');
    const ledgerPath = transcriptLedgerPath(fixture.dirs.workspace, chatId);
    const originalRows = probeTranscriptLedger(ledgerPath);
    const sessions = originalRows.filter(row => row.kind === 'session');
    expect(sessions.at(-1)?.value.agentSessionId).toBeString();
    const originalPage = await fixture.client.getMessages(chatId, { limit: 64 });

    await fixture.client.updateSettings({
      ui: {
        agentSwitchCompaction: {
          executorId: fixture.client.executorId,
          enabled: true,
          contextWindowTokens: 200_000,
          agentId: source.agentId,
          model: source.provider.model,
          apiProviderId: source.provider.providerId,
          modelEndpointId: source.provider.endpointId,
          modelProtocol: source.provider.protocol,
          thinkingMode: 'none',
        },
      },
    });
    const compaction = fixture.fakeProviders.openAi.holdNext({ model: source.provider.model });
    const command = 'Synthetic handoff input that must not be committed';
    const handoff = fixture.client.handoffDirectChat({
      chatId, content: command, agent: target, expectedAgentOwnershipEpoch: epoch,
    }).catch(() => undefined);
    const planning = await withTimeout(compaction.received, 15_000, () => 'Handoff did not reach compaction');
    expect(planning.lastUserText).toContain(command);
    expect(fixture.fakeProviders.anthropic.requests()).toHaveLength(0);

    await Promise.all([compaction.expectAbort(), fixture.crashAndRestartGarcon()]);
    await handoff;
    const restored = (await fixture.client.listChats()).sessions.find(chat => chat.id === chatId);
    expect(restored).toMatchObject({ agentId: source.agentId, agentOwnershipEpoch: epoch });
    expect(await fixture.client.getMessages(chatId, { limit: 64 })).toEqual(originalPage);
    expect(probeTranscriptLedger(ledgerPath)).toEqual(originalRows);

    const resumed = await fixture.client.runDirectChat({ chatId, content: 'Synthetic source resume', agent: source });
    expect((await fixture.client.waitForTurnTerminal(chatId, resumed.turnId)).type).toBe('agent-run-finished');
    expect(probeTranscriptLedger(ledgerPath).filter(row => row.kind === 'session')).toEqual(sessions);
    expect(fixture.fakeProviders.anthropic.requests()).toHaveLength(0);
  });
}, 90_000);
