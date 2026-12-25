import { vi } from 'vitest';
import type { ChatSyncPorts } from '../ports.js';
import type { ChatSessionsPort } from '../../sessions/chat-sessions-contract.js';
import type { ChatSessionRecord } from '$lib/chat/sessions/chat-session-types';
import { ConversationUiState } from '$lib/chat/conversation/conversation-ui-state.svelte.js';

export function chatRecord(overrides: Partial<ChatSessionRecord> = {}): ChatSessionRecord {
	return {
		id: 'chat-a',
		parentChatId: null,
		lineage: null,
		projectPath: '/repo',
		orderGroup: 'normal',
		title: 'Chat A',
		agentId: 'claude',
		model: 'opus',
		apiProviderId: null,
		modelEndpointId: null,
		modelProtocol: null,
		permissionMode: 'default',
		thinkingMode: 'none',
		agentSettings: { ownerId: 'claude', schemaVersion: 1, values: {} },
		createdAt: null,
		lastActivityAt: null,
		lastReadAt: null,
		isPinned: false,
		isArchived: false,
		isProcessing: false,
		processingPhase: null,
		isUnread: false,
		activityStatus: null,
		canReloadFromNativeHistory: false,
		status: 'running',
		agentOwnershipEpoch: 'epoch-1',
		tags: [],
		...overrides,
	};
}

type TestPorts = ChatSyncPorts & {
	sessions: ChatSyncPorts['sessions'] & Pick<ChatSessionsPort, 'applyProcessingEvent' | 'reconcileProcessing'>;
};

export function createStores(overrides: Partial<TestPorts> = {}): TestPorts {
	const selectedChat = chatRecord();
	const backgroundChat = chatRecord({ id: 'chat-b', title: 'Chat B' });
	return {
		agentState: { permissionMode: 'default' },
		chatState: { discardChat: vi.fn(), appendLocalNotice: vi.fn() },
		panels: {
			transcriptCache: { readAppliedCursor: vi.fn(() => ({
				transcriptViewId: 'generation-current', lastOrdinal: 1, stale: false,
			})) },
			noticeRevisionFor: () => 0,
			applyCommittedBatch: vi.fn(() => ({ kind: 'applied' as const, localRecoverySurfaceIds: [] })),
			loadChatSnapshot: vi.fn(async () => true),
			panelsForChat: () => [],
			handleViewReplacement: vi.fn(),
			appendLocalNotice: vi.fn(),
			appendServerNotice: vi.fn(),
			removeChat: vi.fn(),
		},
		lifecycle: { currentChatId: 'chat-a' },
		conversationUi: new ConversationUiState(),
		lifecycles: { recordTurnEnded: vi.fn(), recordStopped: vi.fn(), clearTurnStatus: vi.fn() },
		sessions: {
			selectedChatId: selectedChat.id,
			order: [selectedChat.id, backgroundChat.id],
			byId: {
				[selectedChat.id]: selectedChat,
				[backgroundChat.id]: backgroundChat,
			},
			selectedChat,
			setSelectedChatId: vi.fn(),
			patchPreview: vi.fn(),
			patchActivity: vi.fn(),
			quietRefreshChats: vi.fn(),
			applyServerDeletion: vi.fn(),
			patchChat: vi.fn(),
			reconcileProcessing: vi.fn(),
			isChatProcessing: vi.fn(() => selectedChat.isProcessing),
			applyProcessingEvent: vi.fn(),
			patchLastReadAt: vi.fn(),
		},
		readReceiptOutbox: { enqueue: vi.fn() },
		clearDeletedChat: vi.fn(),
		...overrides,
	} satisfies TestPorts;
}
