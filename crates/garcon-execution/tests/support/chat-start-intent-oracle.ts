import type { ChatStartInput, CommandSupport } from '../../../../legacy/server/controller/commands/command-support.ts';
import { commandPayloadHash } from '../../../../legacy/server/controller/commands/command-ledger.ts';
import { StartCommands } from '../../../../legacy/server/controller/commands/start-commands.ts';

export async function startIntentTrace(input: Partial<ChatStartInput>) {
  let payload: Record<string, unknown> | undefined;
  const stopAtAccept = new Error('captured intent');
  const support = {
    requireChatId: (value: string) => value,
    withChatMutationLock: (_: string, run: (deadline: number) => Promise<unknown>) => run(20_000),
    assertContent: () => {},
    assertAttachmentsSupported: () => {},
    deps: {
      ledger: {
        getRecord: async () => null,
        accept: async (input: {payload: Record<string, unknown>}) => {
          payload = input.payload;
          throw stopAtAccept;
        },
      },
      agents: {
        assertExecutorReady: () => {},
        hasAgent: () => true,
        executionPolicy: () => 'conversation',
        assertExecutionModeSelectionSupported: () => {},
        validateConfiguration: async () => {},
      },
      chats: { getChat: (id: string) => id === '1783725900000001' ? {} : null },
      preambles: { snapshot: () => ({ preambles: [] }) },
      inspectProject: async () => ({ kind: 'available', effectiveProjectKey: '/real/project' }),
    },
  };
  try {
    await new StartCommands(support as CommandSupport).submitStart({
      origin: 'interactive',
      chatId: '1783725900000000',
      agentId: 'synthetic',
      projectPath: '/workspace/project ',
      model: 'synthetic-model',
      permissionMode: 'default',
      thinkingMode: 'none',
      agentSettings: { ownerId: 'synthetic', schemaVersion: 1, values: {} },
      clientRequestId: 'request',
      clientMessageId: 'message',
      command: ' synthetic prompt ',
      tags: [],
      ...input,
    });
  } catch (error) {
    if (error !== stopAtAccept) throw error;
  }
  if (!payload) throw new Error('Start did not reach acceptance');
  return { payload, hash: commandPayloadHash(payload) };
}
