import type { ChatListEntry } from '$shared/chat-list';
import type { ExecutorSnapshot } from '$shared/executors';
import { remoteExecutor } from '$lib/executors/__tests__/fixtures';

export const remoteFilesExecutor = {
	...remoteExecutor,
	executorServices: { ...remoteExecutor.executorServices, files: true },
} satisfies ExecutorSnapshot;

export function chatEntry(id: string, overrides: Partial<ChatListEntry> = {}): ChatListEntry {
	return {
		id,
		parentChatId: null,
		lineage: null,
		agentId: 'codex',
		agentOwnershipEpoch: 'epoch-1',
		model: 'default',
		permissionMode: 'default',
		thinkingMode: 'none',
		agentSettings: { ownerId: 'codex', schemaVersion: 1, values: {} },
		title: `Chat ${id}`,
		projectPath: '/project',
		orderGroup: 'normal',
		tags: [],
		activity: {
			createdAt: '2026-12-01T00:00:00.000Z',
			lastActivityAt: '2026-12-01T00:00:00.000Z',
			lastReadAt: '2026-12-01T00:00:00.000Z',
		},
		preview: { lastMessage: 'Preview' },
		isPinned: false,
		isArchived: false,
		isActive: false,
		isProcessing: false,
		processingPhase: null,
		activityStatus: null,
		canReloadFromNativeHistory: false,
		isUnread: false,
		...overrides,
	};
}
