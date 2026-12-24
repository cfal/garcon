import type { ChatSessionRecord } from '$lib/chat/sessions/chat-session-types';
import * as m from '$lib/paraglide/messages.js';

export const SIDEBAR_PREVIEW_NOW = new Date('2026-11-15T12:00:00.000Z');
export const PREVIEW_REMOTE_EXECUTOR_ID = 'preview-remote';

const parent: ChatSessionRecord = {
	id: '1794000000000001',
	parentChatId: null,
	lineage: null,
	executorId: 'local',
	projectPath: '/workspace/app',
	orderGroup: 'normal',
	title: 'Release audit',
	agentId: 'claude',
	model: null,
	permissionMode: 'default',
	thinkingMode: 'none',
	agentSettings: { ownerId: 'claude', schemaVersion: 1, values: {} },
	createdAt: '2026-11-01T09:00:00.000Z',
	lastActivityAt: '2026-11-01T10:00:00.000Z',
	lastReadAt: null,
	isPinned: false,
	isArchived: false,
	isProcessing: false,
	processingPhase: null,
	activityStatus: null,
	canReloadFromNativeHistory: false,
	isUnread: false,
	status: 'running',
	agentOwnershipEpoch: null,
	lastMessage: 'Release checklist complete.',
	tags: [],
};

const delegate = {
	...parent,
	parentChatId: parent.id,
	projectPath: '/workspace/app/packages/api',
};

const verification = {
	...delegate,
	id: '1794000000000006',
	title: 'Verify release',
	lastMessage: 'Checking the build and tests.',
};

export const SIDEBAR_PREVIEW_CHATS: ChatSessionRecord[] = [
	{
		...parent,
		id: '1794000000000003',
		title: 'Weekly notes',
		projectPath: '/workspace/notes',
		executorId: PREVIEW_REMOTE_EXECUTOR_ID,
		lastActivityAt: '2026-11-09T11:00:00.000Z',
		lastMessage: 'Summary ready for review.',
	},
	parent,
	verification,
	{
		...delegate,
		id: '1794000000000002',
		title: 'Investigate failing tests',
		isUnread: true,
		lastActivityAt: '2026-11-15T11:45:00.000Z',
		lastMessage: 'The targeted tests now pass.',
	},
	{
		...delegate,
		id: '1794000000000005',
		parentChatId: verification.id,
		title: 'Failed build',
		isUnread: true,
		activityStatus: 'error',
		lastActivityAt: '2026-11-15T11:50:00.000Z',
		lastMessage: 'Build failed.',
	},
	{
		...delegate,
		id: '1794000000000004',
		title: 'Previous release audit',
		isArchived: true,
		orderGroup: 'archived',
		lastMessage: 'The previous release is complete.',
	},
];

export function describePreviewChat(chat: ChatSessionRecord): string {
	const statuses: string[] = [];
	if (chat.isUnread) statuses.push(m.sidebar_chat_unread());
	if (chat.activityStatus === 'error') statuses.push(m.sidebar_chat_status_error());
	if (chat.isArchived) statuses.push(m.sidebar_chat_archived_status());
	const title = statuses.length ? `${chat.title} (${statuses.join(', ')})` : chat.title;

	const owner = SIDEBAR_PREVIEW_CHATS.find((item) => item.id === chat.parentChatId);
	if (owner) {
		return m.sidebar_display_preview_delegate({ title, parent: owner.title });
	}
	if (chat.executorId === PREVIEW_REMOTE_EXECUTOR_ID) {
		return m.sidebar_display_preview_independent({ title });
	}
	return m.sidebar_display_preview_parent({ title });
}
