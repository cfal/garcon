import { parseForkChatCommandRequest, parseForkRunCommandRequest } from '../../../../../common/chat-command-contracts.ts';
import { ForkCommands } from '../../../../legacy/server/controller/commands/fork-commands.ts';
import type { CommandLedger } from '../../../../legacy/server/controller/commands/command-ledger.ts';

export async function forkCommandIdentity(kind: 'fork' | 'fork-run', input: unknown) {
  type Acceptance = Parameters<CommandLedger['accept']>[0];
  const record = { key: 'fixture', status: 'finished', clientRequestId: 'request', turnId: 'turn',
    acceptedAt: '2026-11-28T09:00:00.000Z', chatId: '1795810498301001', commandType: kind };
  const accepted: Acceptance[] = [];
  const support = {
    deps: { ledger: {
      getRecord: async () => record,
      accept: async (value: Acceptance) => {
        accepted.push(value);
        return { kind: 'duplicate', record };
      },
    } },
    requireChatId: (value: string) => value,
    requireClientRequestId: (value: string) => value,
    withChatMutationLocks: async (_ids: string[], run: (deadline: number) => Promise<unknown>) => run(500),
    assertContent: () => {},
    throwOnConflict: () => {},
    throwRecordedExecutionFailure: () => {},
    projectCommandChat: async () => null,
  };
  // A completed duplicate reaches identity construction without preparing a fork.
  const commands: ForkCommands = Reflect.construct(ForkCommands, [support]);
  if (kind === 'fork') await commands.forkChat(parseForkChatCommandRequest(input));
  else await commands.submitForkRun(parseForkRunCommandRequest(input));
  if (accepted.length !== 1) throw new Error('Expected one command acceptance');
  const payload = accepted[0]!.payload;
  return { payload, wire: JSON.stringify(payload) };
}
