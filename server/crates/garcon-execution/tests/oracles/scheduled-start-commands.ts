import { CommandSupport } from '../../../../legacy/server/controller/commands/command-support.ts';
import { StartCommands } from '../../../../legacy/server/controller/commands/start-commands.ts';
import { parseChatId } from '../../../../../common/chat-id.ts';

type Input = Parameters<StartCommands['submitScheduledStart']>[0];

export async function forwardScheduledStart(overrides: Partial<Input>) {
  const input: Input = {
    chatId: parseChatId('1000000000000001'),
    clientRequestId: 'scheduled-request', clientMessageId: 'scheduled-message',
    agentId: 'shell', projectPath: '/workspace/synthetic', command: '  synthetic text \n',
    model: 'notes', apiProviderId: null, modelEndpointId: null, modelProtocol: null,
    permissionMode: 'default', thinkingMode: 'none', tags: ['synthetic'],
    agentSettingsById: { shell: { ownerId: 'shell', schemaVersion: 1, values: { mode: 'fixture' } } },
    ...overrides,
  };
  const calls: unknown[] = [];
  const commands = new StartCommands({} as CommandSupport);
  commands.submitStart = async (request) => {
    calls.push({
      origin: request.origin, title: request.title ?? null,
      clientRequestId: request.clientRequestId, clientMessageId: request.clientMessageId, chatId: request.chatId,
      parentChatId: request.parentChatId ?? null, agentId: request.agentId, projectPath: request.projectPath,
      executorId: request.executorId ?? null, model: request.model, apiProviderId: request.apiProviderId ?? null,
      modelEndpointId: request.modelEndpointId ?? null, modelProtocol: request.modelProtocol ?? null,
      permissionMode: request.permissionMode, thinkingMode: request.thinkingMode,
      agentSettings: request.agentSettings ?? null, command: request.command, images: request.images,
      tags: request.tags ?? null, orderedPreambleIds: request.orderedPreambleIds ?? null,
    });
    return {
      success: true, commandType: 'chat-start', chatId: request.chatId, turnId: 'turn-1',
      clientRequestId: request.clientRequestId, acceptedAt: '2030-01-01T12:00:00.000Z',
      status: 'accepted', chat: null,
    };
  };
  const outcome = await commands.submitScheduledStart(input);
  return { calls, chatId: outcome.chatId };
}
