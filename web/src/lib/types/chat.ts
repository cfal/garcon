export interface PendingPermissionRequest {
	permissionOccurrenceId: string;
	requestedTool: import('$shared/chat-types').ToolUseChatMessage;
	reason?: string;
	chatId?: string | null;
	receivedAt?: Date;
	control?: import('$shared/chat-transient-feed').ChatTransientControlAction;
	transcript?: {
		transcriptViewId: string;
		afterOrdinal: number;
	};
}
