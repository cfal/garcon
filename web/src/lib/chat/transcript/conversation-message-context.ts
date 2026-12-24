export interface ConversationMessageChatContext {
	executorId?: string | null;
	chatId: string;
	projectPath: string | null;
	executorBindingAuthoritative?: boolean;
}
