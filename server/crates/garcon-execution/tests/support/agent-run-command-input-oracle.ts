import { parseAgentRunCommandRequest } from '../../../../../common/chat-command-contracts.ts';
import { agentRunCommandPayload, runOptionsForCommand } from '../../../../legacy/server/controller/agents/agent-run-command-input.ts';

export function agentRunCommandPayloadTrace(overrides: Record<string, unknown>) {
  const input = parseAgentRunCommandRequest({
    chatId: '1783725900000000', transcriptViewId: 'view-1', command: 'synthetic prompt',
    clientRequestId: 'request', clientMessageId: 'message', ...overrides,
  });
  const payload = agentRunCommandPayload({
    ...input,
    options: { ...runOptionsForCommand(input), excludedResendOrdinals: input.excludedResendOrdinals },
  }, input.clientMessageId);
  return { payload, wire: JSON.stringify(payload) };
}
