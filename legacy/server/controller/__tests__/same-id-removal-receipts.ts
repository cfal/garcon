import { expect, it } from 'bun:test';
import { KeyedPromiseLock } from '../../common/keyed-lock.js';
import type { AgentRegistry } from '../agents/registry.js';
import { projectAgentTurnReceipt } from '../commands/agent-turn-receipt-projector.js';
import { CommandLedger } from '../commands/command-ledger.js';
import { transcriptViewId } from '../ledger/contracts.js';

interface Fixture {
  agent: {
    transcript: Parameters<AgentRegistry['onTranscriptCommitted']>[0];
    finished: Parameters<AgentRegistry['onFinished']>[0];
  };
  chats: { removed(chatId: string, reason: 'user-deletion'): void };
  published: readonly { type: string }[];
  wiring: { waitForIdle(): Promise<void> };
}

export function testSameIdRemovalReceipts(createFixture: (options: {
  commandLedgerInstance: CommandLedger;
  chatRegistry: { hasChat(): boolean; getChat(): { chatId: string } | null };
  queue: { onAgentTurnTerminal(): Promise<{ kind: 'settled' }> };
}) => Fixture): void {
  it('settles deleted receipts without sweeping a same-ID successor behind a held terminal', async () => {
    const chatId = 'chat-1';
    const old = { commandType: 'agent-run', clientRequestId: 'request-1', turnId: 'turn-1' } as const;
    const successor = { commandType: 'chat-start', clientRequestId: 'replacement-request', turnId: 'replacement-turn' } as const;
    const ledger = new CommandLedger();
    const lock = new KeyedPromiseLock();
    const entered = Promise.withResolvers<void>();
    const release = Promise.withResolvers<void>();
    const abort = new AbortController();
    let registered = true;
    const fixture = createFixture({
      commandLedgerInstance: ledger,
      chatRegistry: { hasChat: () => registered, getChat: () => registered ? { chatId } : null },
      queue: { onAgentTurnTerminal: async () => {
        entered.resolve();
        await release.promise;
        return { kind: 'settled' };
      } },
    });
    const publishTerminal = async (turn: typeof old | typeof successor, view: string) => {
      const viewId = transcriptViewId(view);
      await fixture.agent.transcript({
        type: 'run-ended', chatId, viewId, runId: turn.turnId, finalResponse: null,
        row: { kind: 'run-ended', viewId, at: '2026-08-12T00:00:00.000Z', ordinal: 3,
          providerMeta: null, outcome: 'finished', origin: 'provider' },
      });
      await fixture.agent.finished(chatId, 0, turn, 'finished');
    };
    await ledger.accept({ ...old, chatId, payload: {} });
    const oldReceipt = ledger.waitForTurnTerminal(chatId, old.turnId, abort.signal);
    void oldReceipt.catch(() => {});
    const oldPublication = publishTerminal(old, 'view-1');
    try {
      await entered.promise;
      await lock.runExclusive(`chat:${chatId}`, async () => {
        ledger.beginChatDeletion(chatId);
        registered = false;
        fixture.chats.removed(chatId, 'user-deletion');
      });
      await lock.runExclusive(`chat:${chatId}`, async () => {
        expect(registered).toBe(false);
        registered = true;
        expect(await ledger.accept({ ...successor, chatId, payload: {} })).toMatchObject({ kind: 'accepted' });
      });
      expect((await ledger.getTurnRecord(chatId, old.turnId))?.publicTerminalAt).toBeUndefined();
      expect(fixture.published.some((message) => message.type === 'chat-session-deleted')).toBe(false);
      release.resolve();
      await fixture.wiring.waitForIdle();

      const deleted = await oldReceipt;
      expect(deleted).toMatchObject({ turnId: old.turnId, interruptionReason: 'chat-deleted' });
      const pending = await ledger.getTurnRecord(chatId, successor.turnId);
      expect(pending?.turnId).toBe(successor.turnId);
      expect(pending?.interruptionReason).toBeUndefined();
      expect(pending?.publicTerminalAt).toBeUndefined();

      await publishTerminal(successor, 'view-2');
      const settled = await ledger.getTurnRecord(chatId, successor.turnId);
      if (!settled) throw new Error('Successor receipt missing');
      expect(projectAgentTurnReceipt(settled)).toMatchObject({ kind: 'found', receipt: { state: 'completed' } });
      expect(await ledger.getTurnRecord(chatId, old.turnId)).toEqual(deleted);
    } finally {
      abort.abort();
      release.resolve();
      await oldPublication;
      await fixture.wiring.waitForIdle();
    }
  });
}
