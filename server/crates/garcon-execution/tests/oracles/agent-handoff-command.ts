import { agentHandoffReplayDisposition } from '../../../../legacy/server/controller/agents/agent-handoff-command.ts';
import type { AgentHandoffRequest } from '../../../../../common/chat-command-contracts.ts';

export function replayDisposition(
  handoff: boolean,
  agent: string | null,
  epoch: string | null,
  status: string,
  unpublishedFailure: boolean,
) {
  const request: AgentHandoffRequest = {
    target: { agentId: 'codex', model: 'fixture-model' },
    expectedAgentOwnershipEpoch: 'source-epoch',
  };
  return agentHandoffReplayDisposition({
    handoff: handoff ? request : undefined,
    currentAgentId: agent ?? undefined,
    currentOwnershipEpoch: epoch ?? undefined,
    recordStatus: status,
    isUnpublishedPreScheduleFailure: unpublishedFailure,
  });
}
