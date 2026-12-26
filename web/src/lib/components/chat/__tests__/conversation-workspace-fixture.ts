import { vi } from 'vitest';
import { getChatExecutionControl, getChatMessages, stopChat } from '$lib/api/chats.js';
import { getGitRefs } from '$lib/api/git.js';
import type { ChatExecutionControlState } from '$shared/chat-execution-control';
import type { QueueEntry } from '$shared/queue-state';

vi.mock('$lib/api/chats.js', () => ({
	compactChat: vi.fn(),
	createQueuedInput: vi.fn(),
	deleteQueuedInput: vi.fn(),
	forkChat: vi.fn(),
	forkRunChat: vi.fn(),
	selfHandoffRunChat: vi.fn(),
	getChatMessages: vi.fn(),
	getChatExecutionControl: vi.fn(),
	interruptAndSendChat: vi.fn(),
	pauseChatQueue: vi.fn(),
	resumeChatQueue: vi.fn(),
	runChat: vi.fn(),
	steerChat: vi.fn(),
	steerQueuedEntry: vi.fn(),
	sendPermissionDecision: vi.fn(),
	startChat: vi.fn(),
	stopChat: vi.fn(),
	replaceQueuedInput: vi.fn(),
	updateChatModel: vi.fn(),
	updateExecutionSettings: vi.fn(),
}));

vi.mock('$lib/api/git.js', async (importOriginal) => {
	const actual = await importOriginal<typeof import('$lib/api/git.js')>();
	return { ...actual, getGitRefs: vi.fn() };
});

vi.mock('$lib/chat/sync/router.svelte.js', () => ({
	createEventRouter: vi.fn(),
}));

vi.mock('$lib/components/chat/transcript/ConversationFeed.svelte', async () => ({
	default: (await import('../transcript/__tests__/ConversationFeedStub.svelte')).default,
}));

vi.mock('$lib/components/chat/composer/PromptComposer.svelte', async () => ({
	default: (await import('../composer/__tests__/PromptComposerStub.svelte')).default,
}));

vi.mock('$lib/components/git/NewBranchModal.svelte', async () => ({
	default: (await import('./GenericStub.svelte')).default,
}));

vi.mock('$lib/components/chat/queue/QueueControls.svelte', async () => ({
	default: (await import('../queue/__tests__/QueueControlsCapabilityStub.svelte')).default,
}));

export function idleExecutionControl(entries: QueueEntry[] = []): ChatExecutionControlState {
	return {
		serverInstanceId: 'server-instance-test',
		queue: {
			entries,
			steeringEntryId: null,
			recentlyDispatched: [],
			pause: null,
			reorderRevision: 0,
		},
		version: 0,
		updatedAt: null,
	};
}

export function answerConversationRequests(): void {
	vi.mocked(getChatMessages).mockResolvedValue({
		historyState: { kind: 'complete' },
		chatId: 'chat-1',
		transcriptViewId: 'gen-1',
		messages: [],
		lastOrdinal: 0,
		pageOldestOrdinal: 0,
		pageNewestOrdinal: 0,
		nextBeforeOrdinal: null,
		hasMore: false,
		limit: 50,
		resendCandidates: [],
	});
	vi.mocked(getChatExecutionControl).mockResolvedValue({
		success: true,
		chatId: 'chat-1',
		control: idleExecutionControl(),
	});
	vi.mocked(stopChat).mockResolvedValue({
		success: true,
		outcome: 'interrupt-requested',
		commandType: 'stop',
		clientRequestId: 'cmd-stop',
		status: 'accepted',
		acceptedAt: '2026-01-01T00:00:00.000Z',
		control: idleExecutionControl(),
	});
	vi.mocked(getGitRefs).mockReset().mockResolvedValue({ refs: [] });
}
