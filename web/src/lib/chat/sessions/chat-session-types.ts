import type { PermissionMode, ThinkingMode } from '$lib/types/chat';
import type { AgentSettingsEnvelope } from '$shared/agent-integration';
import type { ApiProtocol } from '$shared/api-providers';
import type { ChatOrderGroup } from '$shared/chat-list';
import type { ChatLineage } from '$shared/chat-parentage';
import type { ChatProcessingPhase } from '$shared/chat-types';
import type { ChatActivityStatus } from '$shared/chat-activity';
import type { ScriptPermissions } from '$shared/script-permissions';

export type ChatStatus = 'draft' | 'running';
export type SessionAgentId = string;

export interface ChatStartupConfig {
	executorId?: string;
	agentId: SessionAgentId;
	model: string;
	apiProviderId?: string | null;
	modelEndpointId?: string | null;
	modelProtocol?: ApiProtocol | null;
	permissionMode: PermissionMode;
	thinkingMode: ThinkingMode;
	agentSettings: AgentSettingsEnvelope;
	firstMessage: string;
	initialImages?: File[];
	tags?: string[];
	orderedPreambleIds?: readonly string[];
}

export interface NewChatConfig extends ChatStartupConfig {
	projectPath: string;
}

export interface ChatSessionRecord {
	executorId?: string | null;
	id: string;
	parentChatId: string | null;
	lineage: ChatLineage | null;
	projectPath: string;
	orderGroup: ChatOrderGroup | null;
	title: string;
	agentId: SessionAgentId;
	model: string | null;
	apiProviderId?: string | null;
	modelEndpointId?: string | null;
	modelProtocol?: ApiProtocol | null;
	permissionMode: PermissionMode;
	thinkingMode: ThinkingMode;
	agentSettings: AgentSettingsEnvelope;
	createdAt: string | null;
	lastActivityAt: string | null;
	lastReadAt: string | null;
	isPinned: boolean;
	isArchived: boolean;
	isProcessing: boolean;
	processingPhase: ChatProcessingPhase | null;
	activityStatus: ChatActivityStatus | null;
	activeOrderAt?: string;
	canReloadFromNativeHistory: boolean;
	isUnread: boolean;
	status: ChatStatus;
	scriptPermissionMode?: ScriptPermissions['mode'];
	agentOwnershipEpoch: string | null;
	lastMessage?: string;
	tags: string[];
	firstMessage?: string;
}

export type ChatSessionRouterView = Readonly<
	Pick<ChatSessionRecord, 'id' | 'projectPath' | 'agentId' | 'model' | 'title'>
>;
