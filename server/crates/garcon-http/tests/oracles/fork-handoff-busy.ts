import { DomainError } from '../../../../legacy/server/common/domain-error.ts';
import { emptyStoredChatExecutionControl } from '../../../../legacy/server/controller/chat-execution/control-state.ts';
import { withCurrentExecutionControl } from '../../../../legacy/server/controller/lib/command-execution-control-error.ts';
import { createRouteCommandLedger, createRouteCommandService } from '../../../../legacy/server/controller/routes/__tests__/chat-routes-test-utils.js';
import { createChatCommandRoutes } from '../../../../legacy/server/controller/routes/chat-command-routes.ts';

type Command = 'fork-run' | 'handoff-run' | 'agent-handoff';

export async function busyCommandResponse(command: Command) {
  const chatId = '1000000000000002';
  const registry = { getChat: () => null, hasChat: () => false };
  const queue = {
    readChatExecutionControl: async () => emptyStoredChatExecutionControl('fixture-instance'),
  };
  const unused = (): never => { throw new Error('Unexpected command fixture call'); };
  const agents = { getRunningSessions: unused, updateSessionSettings: unused };
  const rejectBusy = async (): Promise<never> => {
    throw await withCurrentExecutionControl({
      chatId,
      error: new DomainError('SESSION_BUSY', 'Another chat turn already owns execution', 409, true),
      handoff: command === 'agent-handoff',
      readControl: queue.readChatExecutionControl,
    });
  };
  const commands = Object.assign(createRouteCommandService({
    registry, queue, agents,
    settings: {}, metadata: {}, commandLedger: createRouteCommandLedger(), handoffs: undefined,
    chatListProjector: undefined, createForkedChat: undefined, ownership: undefined, transientFeeds: undefined,
  }), {
    submitForkRun: rejectBusy,
    submitSelfHandoffRun: rejectBusy,
    submitAgentHandoff: rejectBusy,
  });
  const routes = createChatCommandRoutes({ commands, registry, agents, queue });
  const path = `/api/v1/chats/${command}`;
  const url = new URL(path, 'http://fixture.invalid');
  const request = new Request(url, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(command === 'agent-handoff'
      ? {
        chatId, clientRequestId: 'busy',
        handoff: { expectedAgentOwnershipEpoch: 'fixture-epoch', target: { agentId: 'codex', model: 'synthetic' } },
      }
      : {
        sourceChatId: '1000000000000001', chatId, clientRequestId: 'busy',
        clientMessageId: 'busy-input', command: 'Synthetic prompt.',
      }),
  });
  const response = await routes[path].POST(request, url);
  return { status: response.status, body: await response.json() };
}
