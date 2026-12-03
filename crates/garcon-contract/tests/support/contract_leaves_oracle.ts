import type { ChatDetailsResponse } from "../../../../contract/chat-details.ts";
import type { PublicSharedChatSnapshot } from "../../../../contract/share-types.ts";
import type { PersistedWorkspaceLayoutV2 } from "../../../../contract/workspace-layout.ts";
import { AGENT_HANDOFF_HTTP_TIMEOUT_MS, AGENT_HANDOFF_REQUEST_TIMEOUT_SECONDS } from "../../../../contract/handoff-timeouts.ts";

export { parseCommandQuestionReply, parseCommandUserMessagePresentation, rejectQuestionReply } from "../../../../contract/chat-input-command-parsing.ts";
export { generationModelTestConfigurationKey, isGenerationTestTarget } from "../../../../contract/generation-test-contracts.ts";
export { isGenerateGitNameRequest } from "../../../../contract/git-name.ts";
export { nextRunOrSteerRoute } from "../../../../contract/run-or-steer.ts";
export { renderRuntimeShell } from "../../../../contract/runtime-shell.ts";

export function handoffTimeouts(): [number, number] {
  return [AGENT_HANDOFF_HTTP_TIMEOUT_MS, AGENT_HANDOFF_REQUEST_TIMEOUT_SECONDS];
}

export function chatDetailsWire(details: ChatDetailsResponse): string {
  return JSON.stringify(details);
}

export function workspaceLayoutWire(layout: PersistedWorkspaceLayoutV2): string {
  return JSON.stringify(layout);
}

export function publicSharedSnapshotWire(raw: PublicSharedChatSnapshot): string {
  const { shareToken, title, agentId, model, sharedAt, frozenMessageCount, messages } = raw;
  return JSON.stringify({ shareToken, title, agentId, model, sharedAt, frozenMessageCount, messages });
}
