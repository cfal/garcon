import type { AgentHandoffTarget } from '$shared/chat-command-contracts';
import { effectiveExecutorId } from '$shared/executors';
import type { AgentSettingsEnvelope } from '$shared/agent-integration';
import type { ApiProtocol } from '$shared/api-providers';
import type { PermissionMode, ThinkingMode } from '$shared/chat-modes';
import { cloneAgentSettings } from '$shared/agent-settings';
import { stableJsonStringify } from '$shared/json';

export interface ConversationExecutionSelection extends AgentHandoffTarget {
	agentId: string;
	model: string;
	apiProviderId: string | null;
	modelEndpointId: string | null;
	modelProtocol: ApiProtocol | null;
	permissionMode: PermissionMode;
	thinkingMode: ThinkingMode;
	agentSettings: AgentSettingsEnvelope;
}

export interface ConversationExecutionProjection {
	executorId?: string | null;
	projectPath?: string;
	agentId: string;
	model: string | null;
	apiProviderId?: string | null;
	modelEndpointId?: string | null;
	modelProtocol?: ApiProtocol | null;
	permissionMode: PermissionMode;
	thinkingMode: ThinkingMode;
	agentSettings: AgentSettingsEnvelope;
}

export function sameExecutionProjection(
	left: ConversationExecutionProjection | undefined,
	right: ConversationExecutionProjection | undefined,
): boolean {
	return left === right || Boolean(left && right
		&& left.executorId === right.executorId
		&& left.projectPath === right.projectPath
		&& left.agentId === right.agentId
		&& left.model === right.model
		&& left.apiProviderId === right.apiProviderId
		&& left.modelEndpointId === right.modelEndpointId
		&& left.modelProtocol === right.modelProtocol
		&& left.permissionMode === right.permissionMode
		&& left.thinkingMode === right.thinkingMode
		&& (left.agentSettings === right.agentSettings
			|| stableJsonStringify(left.agentSettings) === stableJsonStringify(right.agentSettings)));
}

export function hasExecutionSelection(
	projection: ConversationExecutionProjection | null | undefined,
): projection is ConversationExecutionProjection & { model: string } {
	return projection?.model ? projection.agentSettings.ownerId === projection.agentId : false;
}

export function executionSelectionFromProjection(
	projection: ConversationExecutionProjection | null | undefined,
): ConversationExecutionSelection | null {
	if (!hasExecutionSelection(projection)) return null;
	return {
		executorId: effectiveExecutorId(projection.executorId),
		projectPath: projection.projectPath,
		agentId: projection.agentId,
		model: projection.model,
		apiProviderId: projection.apiProviderId ?? null,
		modelEndpointId: projection.modelEndpointId ?? null,
		modelProtocol: projection.modelProtocol ?? null,
		permissionMode: projection.permissionMode,
		thinkingMode: projection.thinkingMode,
		agentSettings: cloneAgentSettings(projection.agentSettings),
	};
}
