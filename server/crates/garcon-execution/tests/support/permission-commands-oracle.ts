import { AgentCallError } from '../../../../legacy/server-agents/interface/src/index.ts';
import { parsePermissionDecisionCommandRequest } from '../../../../../common/chat-command-contracts.ts';
import { ExecutorSessionLostError } from '../../../../legacy/server/common/executor-disconnect.ts';
import { KeyedPromiseLock } from '../../../../legacy/server/common/keyed-lock.ts';
import { TransientControlActionError } from '../../../../legacy/server/controller/chats/chat-transient-feed.ts';
import { CommandLedger } from '../../../../legacy/server/controller/commands/command-ledger.ts';
import { CommandSupport } from '../../../../legacy/server/controller/commands/command-support.ts';
import { SessionCommands } from '../../../../legacy/server/controller/commands/session-commands.ts';

const CHAT = '1783725900000000';

export async function permissionCommandsTrace(mode: string) {
  const RealDate = globalThis.Date;
  globalThis.Date = class extends RealDate {
    constructor() { super(60_123); }
    static now() { return 60_123; }
  } as typeof RealDate;
  try {
    let calls = 0;
    const dependencies = {
      ledger: new CommandLedger(),
      chatMutationLock: new KeyedPromiseLock(),
      chats: { getChat: () => ({}) },
      transientFeeds: {
        validateAction: () => {
          if (mode === 'stale') throw new TransientControlActionError('TRANSIENT_CONTROL_STALE');
          if (mode === 'structured' && calls !== 0) {
            throw new TransientControlActionError('TRANSIENT_CONTROL_STALE');
          }
          const requestedTool = mode === 'structured'
            ? {
              type: 'ask-user-question-tool-use',
              questions: [{ id: 'mode', prompt: 'Which mode?', options: [
                { id: 'fast', label: 'Fast' }, { id: 'careful', label: 'Careful' },
              ] }],
            }
            : { type: 'bash-tool-use' };
          return { message: { requestedTool } };
        },
      },
      agents: {
        resolvePermission: async () => {
          if (++calls !== 1) return;
          if (mode === 'lost') throw new ExecutorSessionLostError('not-dispatched', 'synthetic loss');
          if (mode === 'rejected') throw new AgentCallError('rejected', 'synthetic rejection');
          if (mode === 'unknown') throw new Error('synthetic failure');
        },
      },
    };
    const commands = new SessionCommands(new CommandSupport(
      dependencies as ConstructorParameters<typeof CommandSupport>[0],
    ));
    const input = {
      clientRequestId: 'request', chatId: CHAT, permissionOccurrenceId: 'request-1',
      allow: true, alwaysAllow: false,
      control: { serverInstanceId: 'server', chatId: CHAT, runId: 'run-1', permissionOccurrenceId: 'request-1' },
    };
    const answer = (questionId: string, selectedOptionIds: string[]) => ({
      type: 'ask-user-question-response', outcome: 'answered',
      answers: [{ questionId, selectedOptionIds }],
    });
    const responses = mode === 'structured'
      ? [undefined, answer('unknown', ['careful']), answer('mode', ['unknown']),
        answer('mode', ['fast', 'careful']), answer('mode', ['careful']), answer('mode', ['careful'])]
      : [undefined, undefined, undefined];
    const replies = [];
    for (const response of responses) {
      try {
        replies.push(await commands.submitPermissionDecision(parsePermissionDecisionCommandRequest(
          response === undefined ? input : { ...input, response },
        )));
      } catch (error) {
        const failure = error as Error & { code: string; status: number; retryable: boolean };
        replies.push({ error: { code: failure.code, message: failure.message, status: failure.status, retryable: failure.retryable } });
      }
    }
    return { replies, calls };
  } finally {
    globalThis.Date = RealDate;
  }
}
