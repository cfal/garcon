import type { ChatSessionsPort } from '../sessions/chat-sessions-contract.js';
import type { ConversationPanelRegistry } from '../conversation/conversation-panel-registry.svelte.js';
import type { ConversationLifecyclePort } from '../conversation/conversation-lifecycle-registry.svelte.js';
import type { ConversationUiPort } from '../conversation/conversation-ui-state.svelte.js';
import type { AgentState } from '../conversation/agent-state.svelte.js';
import type { ActiveTranscriptPort } from '../transcript/active-transcript-port.js';
import type { ChatDraftStore } from '../composer/chat-draft-store.svelte.js';

export interface ChatSyncPorts {
	sessions: Pick<ChatSessionsPort,
		'byId' | 'selectedChat' | 'selectedChatId' | 'order' | 'setSelectedChatId' | 'patchPreview' |
		'patchActivity' | 'quietRefreshChats' | 'applyServerDeletion' | 'patchChat' |
		'isChatProcessing' | 'patchLastReadAt'>;
	lifecycles: Pick<ConversationLifecyclePort, 'recordTurnEnded' | 'recordStopped' | 'clearTurnStatus'>;
	lifecycle: { readonly currentChatId: string | null };
	chatState: Pick<ActiveTranscriptPort, 'appendLocalNotice'> & { discardChat(chatId: string): void };
	panels: Pick<ConversationPanelRegistry,
		'appendLocalNotice' | 'appendServerNotice' | 'applyCommittedBatch' | 'noticeRevisionFor' |
		'loadChatSnapshot' | 'handleViewReplacement' | 'removeChat'> & {
			readonly transcriptCache: Pick<ConversationPanelRegistry['transcriptCache'], 'readAppliedCursor'>;
			panelsForChat(chatId: string): readonly unknown[];
		};
	agentState: Pick<AgentState, 'permissionMode'>;
	conversationUi: ConversationUiPort;
	readReceiptOutbox: { enqueue(chatId: string, readAt: string): void };
	chatDrafts?: Pick<ChatDraftStore, 'discardChat'>;
	clearDeletedChat(chatId: string): void;
}
