import { KeyedPromiseLock } from '../../../../legacy/server/common/keyed-lock.ts';
import { CommandLedger } from '../../../../legacy/server/controller/commands/command-ledger.ts';
import { CommandSupport } from '../../../../legacy/server/controller/commands/command-support.ts';
import { SessionCommands } from '../../../../legacy/server/controller/commands/session-commands.ts';

const CHAT = '1783725900000000';

export async function deleteCommandTrace(mode: string) {
  const RealDate = globalThis.Date;
  globalThis.Date = class extends RealDate {
    constructor() { super(60_123); }
    static now() { return 60_123; }
  } as typeof RealDate;
  try {
    let registered = mode !== 'missing';
    let name: string | null = 'Synthetic title';
    const effects: string[] = [];
    const ledger = new CommandLedger();
    await ledger.accept({
      commandType: 'agent-run', chatId: CHAT, clientRequestId: 'request',
      turnId: 'turn', payload: { command: 'synthetic' },
    });
    const dependencies = {
      ledger,
      chatMutationLock: new KeyedPromiseLock(),
      chats: { getChat: () => registered ? {} : null },
      handoffs: { cancelPreparation: () => { effects.push('cancel-handoff'); } },
      queue: {
        abortForChatDeletion: async () => {
          effects.push('abort');
          if (mode === 'abort-error') throw new Error('synthetic abort failure');
          return true;
        },
        rollbackChatDeletion: () => {},
        deleteChatQueueFile: async () => {},
      },
      ownership: {
        delete: async () => {
          if (mode === 'journal-error') {
            await ledger.markPublicTerminal(CHAT, 'turn', 'chat-deleted');
            throw new Error('synthetic journal failure');
          }
          registered = false;
          if (mode === 'cleanup-error') throw new Error('synthetic cleanup failure');
        },
      },
      settings: {
        removeFromAllOrderLists: async () => {},
        removeSessionName: async () => { name = null; },
      },
    };
    const commands = new SessionCommands(new CommandSupport(
      dependencies as ConstructorParameters<typeof CommandSupport>[0],
    ));
    let reply: unknown;
    try {
      reply = await commands.deleteChat({ chatId: CHAT });
    } catch (error) {
      const failure = error as Error & { code?: string; status?: number; retryable?: boolean };
      reply = { error: {
        code: failure.code ?? null, message: failure.message,
        status: failure.status ?? null, retryable: failure.retryable ?? null,
      } };
    }
    const record = await ledger.getTurnRecord(CHAT, 'turn');
    return {
      reply, effects, registered, name,
      publicTerminal: record?.publicTerminalAt ?? null,
      interruptionReason: record?.interruptionReason ?? null,
    };
  } finally {
    globalThis.Date = RealDate;
  }
}
