import { beforeEach, describe, expect, it, vi } from 'vitest';

import { compactChat, forkChat, forkRunChat, selfHandoffRunChat } from '$lib/api/chats.js';
import { scheduleChatPrompt } from '$lib/api/scheduled-prompts.js';
import { ApiError, ApiMutationOutcomeUnknownError } from '$lib/api/client.js';
import { AssistantMessage, UserMessage } from '$shared/chat-types';
import type { TranscriptMessage } from '$shared/chat-view';
import type { ChatSessionRecord } from '$lib/chat/sessions/chat-session-types';
import type { LocalNoticeType } from '$lib/chat/transcript/local-notice.js';
import type { ChatTagReconciliationKind } from '$lib/chat/sessions/chat-sessions-contract.js';
import { ChatTagMutationBlockedError } from '$lib/chat/sessions/chat-tag-mutation-result.js';
import { SidebarOrderController } from '$lib/sidebar/display/sidebar-order-controller.svelte';
import { projectionInput } from '$lib/sidebar/display/__tests__/sidebar-fixtures';
import type { ReorderChatRequest, ReorderChatResponse } from '$shared/chat-order-contracts';
import {
	ConversationSlashCommandService,
	type ConversationSlashCommandDeps,
} from '$lib/chat/conversation/conversation-slash-command-service.js';

vi.mock('$lib/api/chats.js', () => ({
	compactChat: vi.fn(),
	createQueuedInput: vi.fn(),
	forkChat: vi.fn(),
	forkRunChat: vi.fn(),
	selfHandoffRunChat: vi.fn(),
	runChat: vi.fn(),
	steerChat: vi.fn(),
	steerQueuedEntry: vi.fn(),
	startChat: vi.fn(),
}));

vi.mock('$lib/api/scheduled-prompts.js', () => ({
	scheduleChatPrompt: vi.fn(),
}));

const mockCompactChat = vi.mocked(compactChat);
const mockForkChat = vi.mocked(forkChat);
const mockForkRunChat = vi.mocked(forkRunChat);
const mockSelfHandoffRunChat = vi.mocked(selfHandoffRunChat);
const mockScheduleChatPrompt = vi.mocked(scheduleChatPrompt);

function createChat(overrides: Partial<ChatSessionRecord> = {}): ChatSessionRecord {
	return {
		id: 'chat-1',
		projectPath: '/workspace/project',
		orderGroup: 'normal',
		title: 'Chat',
		agentId: 'claude',
		model: 'sonnet',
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
		tags: [],
		...overrides,
		parentChatId: overrides.parentChatId ?? null,
		lineage: overrides.lineage ?? null,
		agentOwnershipEpoch:
			overrides.agentOwnershipEpoch === undefined ? 'epoch-1' : overrides.agentOwnershipEpoch,
	};
}

function createServerEntry(id: string) {
	return {
		id,
		parentChatId: null,
		lineage: null,
		agentId: 'claude',
		agentOwnershipEpoch: 'epoch-1',
		model: 'sonnet',
		permissionMode: 'default' as const,
		thinkingMode: 'none' as const,
		agentSettings: { ownerId: 'claude', schemaVersion: 1, values: {} },
		title: 'Forked chat',
		projectPath: '/workspace/project',
		effectiveProjectKey: '/workspace/project',
		orderGroup: 'normal' as const,
		tags: [],
		activity: { createdAt: null, lastActivityAt: null, lastReadAt: null },
		preview: { lastMessage: '' },
		isPinned: false,
		isArchived: false,
		isActive: false,
		isProcessing: false,
		processingPhase: null,
		isUnread: false,
		activityStatus: null,
		canReloadFromNativeHistory: false,
	};
}

type SlashCommandModelCatalog = ReturnType<ConversationSlashCommandDeps['modelCatalogForExecutor']>;

function createDeps(chat = createChat()) {
	const cursor = { transcriptViewId: 'view-1', lastOrdinal: 9 };
	let inputText = 'original command';
	let images: File[] = [];
	let contentRevision = 0;
	const restoreDraftIfRevision = vi.fn(
		(_chatId: string, expectedRevision: number, text: string, restoredImages: readonly File[]) => {
			if (contentRevision !== expectedRevision) return false;
			inputText = text;
			images = [...restoredImages];
			contentRevision += 2;
			return true;
		},
	);
	const composerState = {
		get inputText() {
			return inputText;
		},
		set inputText(value: string) {
			inputText = value;
			contentRevision += 1;
		},
		get images() {
			return images;
		},
		set images(value: File[]) {
			images = value;
			contentRevision += 1;
		},
		get contentRevision() {
			return contentRevision;
		},
		clearAfterSubmit: vi.fn(() => {
			inputText = '';
			images = [];
			contentRevision += 2;
			return contentRevision;
		}),
		restoreDraftIfRevision,
	};
	let noticeRevision = 0;
	const noticesByChatId: Record<
		string,
		Array<{ noticeType: LocalNoticeType; content: string }>
	> = {};
	const appendLocalNoticeForChat = vi.fn(
		(chatId: string, noticeType: LocalNoticeType, content: string) => {
			noticeRevision += 1;
			noticesByChatId[chatId] = [...(noticesByChatId[chatId] ?? []), { noticeType, content }];
		},
	);
	const noticeRevisionForChat = vi.fn(() => noticeRevision);
	const clearLocalNoticesForChat = vi.fn();
	const sessions = {
		selectedChatId: chat.id,
		byId: { [chat.id]: chat },
		renameChat: vi.fn().mockResolvedValue(true),
		tagReconciliationKind: vi.fn((_chatId: string): ChatTagReconciliationKind => null),
		applyChatTagDelta: vi.fn(
			async (request: {
				chatId: string;
				addTags?: readonly string[];
				removeTags?: readonly string[];
			}) => {
				const current = sessions.byId[request.chatId];
				if (!current) throw new Error('Chat not found');
				const removed = new Set(request.removeTags ?? []);
				const tags = [
					...new Set([
						...current.tags.filter((tag) => !removed.has(tag)),
						...(request.addTags ?? []),
					]),
				].sort();
				const before = new Set(current.tags);
				const after = new Set(tags);
				sessions.byId[request.chatId] = { ...current, tags };
				return {
					success: true as const,
					chatId: request.chatId,
					tags,
					addedTags: tags.filter((tag) => !before.has(tag)),
					removedTags: current.tags.filter((tag) => !after.has(tag)),
				};
			},
		),
		upsertServerChat: vi.fn(),
		setSelectedChatId: vi.fn(),
	};
	const modelCatalog = {
		isValidated: true,
		apiProviderCatalog: [] as SlashCommandModelCatalog['apiProviderCatalog'],
		supportsFork: vi.fn(() => false),
		supportsForkWhileRunning: vi.fn(() => false),
		supportsSteering: vi.fn(() => false),
	};
	const beginTurn = vi.fn();
	const deps = {
		pendingSettings: vi.fn<ConversationSlashCommandDeps['pendingSettings']>(() => null),
		moveChatToBoundary: vi
			.fn<ConversationSlashCommandDeps['moveChatToBoundary']>()
			.mockResolvedValue({
				success: true,
				chatId: chat.id,
				orderGroup: 'normal',
				changed: true,
			}),
		sessions,
		chatState: {
			activeChatId: chat.id,
			entries: [
				{
					ordinal: 9,
					message: new AssistantMessage('2026-07-29T00:00:00.000Z', 'selected reply'),
				},
			] as TranscriptMessage[],
			isUserScrolledUp: true,
			getCursor: vi.fn(() => cursor),
			getCursorForChat: vi.fn(() => cursor),
			appendLocalNoticeForChat,
			noticeRevisionForChat,
			clearLocalNoticesForChat,
		},
		composerState,
		refreshForkSource: vi.fn().mockResolvedValue(undefined),
		trackTurnReply: () => ({
			apply: ({ chatId }) => {
				beginTurn(chatId);
				return true;
			},
			dispose: () => {},
		}),
		modelCatalogForExecutor: vi.fn((_executorId: string) => modelCatalog),
		navigation: { navigateToChat: vi.fn(), openForkedChat: vi.fn() },
		refetchTranscript: vi.fn().mockResolvedValue(undefined),
		confirmHandoffFork: vi.fn().mockResolvedValue(true),
		scrollToBottom: vi.fn(),
	} satisfies ConversationSlashCommandDeps;
	return {
		deps: { ...deps, modelCatalog, beginTurn },
		composerState,
		appendLocalNoticeForChat,
		noticesByChatId,
		noticeRevisionForChat,
		clearLocalNoticesForChat,
		cursor,
	};
}

async function submitCommand(
	service: ConversationSlashCommandService,
	chat: ChatSessionRecord,
	text: string,
	ownsComposer = true,
) {
	const result = service.dispatchSubmission({ chatId: chat.id, chat, text, images: [], ownsComposer });
	if (result.kind !== 'handled') throw new Error(`Expected command: ${text}`);
	return result.outcome;
}

describe('ConversationSlashCommandService', () => {
	it('does not let /move bypass pending sidebar recovery', async () => {
		const chat = createChat();
		const peer = createChat({ id: 'peer' });
		const { deps, composerState } = createDeps(chat);
		const write = vi
			.fn<(request: ReorderChatRequest) => Promise<ReorderChatResponse>>()
			.mockResolvedValue({ success: true, chatId: chat.id, orderGroup: 'normal', changed: true });
		const order = new SidebarOrderController({
			input: projectionInput([chat, peer]),
			write,
			refresh: async () => false,
			sort: async () => ({ changed: false }),
			onError: vi.fn(),
		});
		order.begin('normal', chat.id, { ids: [chat.id, peer.id] });
		order.preview({
			list: 'normal',
			sourceChatId: chat.id,
			targetChatId: peer.id,
			closestEdge: 'bottom',
		});
		order.submit(order.finish('normal')!);
		await vi.waitFor(() => expect(order.recoveryRequired).toBe(true));
		deps.moveChatToBoundary.mockImplementation((id, boundary) =>
			order.moveChatToBoundary(id, boundary),
		);
		composerState.inputText = '/move bottom';
		const dispatch = new ConversationSlashCommandService(deps).dispatchSubmission({
			chatId: chat.id,
			chat,
			text: '/move bottom',
			images: [],
			ownsComposer: true,
		});
		if (dispatch.kind !== 'handled') throw new Error('move command was not handled');
		expect(await dispatch.outcome).toBe('rejected');
		expect(write).toHaveBeenCalledOnce();
		expect(order.orders.normal).toEqual([peer.id, chat.id]);
		expect(composerState.inputText).toBe('/move bottom');
	});
	beforeEach(() => {
		vi.resetAllMocks();
	});

	it('routes supported steering before queue policy despite a stale processing projection', () => {
		const { deps } = createDeps(
			createChat({
				agentId: 'codex',
				isProcessing: false,
			}),
		);
		deps.modelCatalog.supportsSteering.mockReturnValue(true);

		const result = new ConversationSlashCommandService(deps).dispatchSubmission({
			chatId: 'chat-1',
			chat: deps.sessions.byId['chat-1'],
			text: '/steer Focus on the failing assertion',
			images: [],
			ownsComposer: true,
		});

		expect(result).toEqual({ kind: 'steer', content: 'Focus on the failing assertion' });
	});

	it.each(['/fork Continue', '/fork', '/handoff Continue', '/compact'])(
		'does not dispatch %s past a rejected setting',
		async (text) => {
			const { deps } = createDeps();
			deps.modelCatalog.supportsFork.mockReturnValue(true);
			const gate = Promise.withResolvers<boolean>();
			deps.pendingSettings.mockReturnValue(gate.promise);
			const chat = deps.sessions.byId['chat-1'];
			const result = new ConversationSlashCommandService(deps).dispatchSubmission({
				chatId: chat.id,
				chat,
				text,
				images: [],
				ownsComposer: true,
			});
			if (result.kind !== 'handled') throw new Error('Expected an execution command');
			expect(deps.pendingSettings).toHaveBeenCalledWith(chat.id);
			expect(mockForkRunChat).not.toHaveBeenCalled();
			expect(mockForkChat).not.toHaveBeenCalled();
			expect(mockSelfHandoffRunChat).not.toHaveBeenCalled();
			expect(mockCompactChat).not.toHaveBeenCalled();
			gate.resolve(false);
			expect(await result.outcome).toBe('rejected');
			expect(mockForkRunChat).not.toHaveBeenCalled();
			expect(mockForkChat).not.toHaveBeenCalled();
			expect(mockSelfHandoffRunChat).not.toHaveBeenCalled();
			expect(mockCompactChat).not.toHaveBeenCalled();
			expect(deps.composerState.clearAfterSubmit).not.toHaveBeenCalled();
		},
	);

	it.each([
		['/fork Continue', 'submitForkCommand'],
		['/fork', 'submitForkCommand'],
		['/handoff Continue', 'submitHandoffCommand'],
		['/compact', 'submitCompactCommand'],
	] as const)(
		'dispatches %s with the settled settings and preserves the immediate path',
		async (text, method) => {
			const { deps } = createDeps();
			deps.modelCatalog.supportsFork.mockReturnValue(true);
			const service = new ConversationSlashCommandService(deps);
			const submit = vi.spyOn(service, method).mockResolvedValue('accepted');
			const chat = deps.sessions.byId['chat-1'];
			const input = { chatId: chat.id, chat, text, images: [], ownsComposer: true };
			const immediate = service.dispatchSubmission(input);
			expect(submit).toHaveBeenCalledOnce();
			if (immediate.kind !== 'handled') throw new Error('Expected an execution command');
			expect(await immediate.outcome).toBe('accepted');
			submit.mockClear();
			const gate = Promise.withResolvers<boolean>();
			deps.pendingSettings.mockReturnValue(gate.promise);
			const waiting = service.dispatchSubmission(input);
			expect(submit).not.toHaveBeenCalled();
			const current = {
				...chat,
				agentSettings: { ...chat.agentSettings, values: { speed: 'ultrafast' } },
			};
			deps.sessions.byId[chat.id] = current;
			gate.resolve(true);
			if (waiting.kind !== 'handled') throw new Error('Expected an execution command');
			expect(await waiting.outcome).toBe('accepted');
			expect(submit).toHaveBeenCalledOnce();
			expect(submit.mock.calls[0][1]).toBe(current);
		},
	);

	it.each(['deleted', 'owner', 'executor', 'agent', 'selection', 'text'] as const)(
		'does not submit a pending fork after its source changes: %s',
		async (change) => {
			const { deps } = createDeps(
				createChat({ agentOwnershipEpoch: 'epoch-1', executorId: 'local' }),
			);
			deps.modelCatalog.supportsFork.mockReturnValue(true);
			const gate = Promise.withResolvers<boolean>();
			deps.pendingSettings.mockReturnValue(gate.promise);
			const chat = deps.sessions.byId['chat-1'];
			const result = new ConversationSlashCommandService(deps).dispatchSubmission({
				chatId: chat.id,
				chat,
				text: '/fork Continue',
				images: [],
				ownsComposer: true,
			});
			if (result.kind !== 'handled') throw new Error('Expected a fork command');
			if (change === 'deleted') delete deps.sessions.byId[chat.id];
			if (change === 'owner')
				deps.sessions.byId[chat.id] = { ...chat, agentOwnershipEpoch: 'epoch-2' };
			if (change === 'executor')
				deps.sessions.byId[chat.id] = {
					...chat,
					executorId: '22222222-2222-4222-8222-222222222222',
				};
			if (change === 'agent') deps.sessions.byId[chat.id] = { ...chat, agentId: 'codex' };
			if (change === 'selection') deps.sessions.selectedChatId = 'chat-2';
			if (change === 'text') deps.composerState.inputText = 'New draft';
			gate.resolve(true);
			expect(await result.outcome).toBe(
				change === 'selection' || change === 'text' ? 'no-op' : 'rejected',
			);
			expect(mockForkRunChat).not.toHaveBeenCalled();
			expect(deps.composerState.clearAfterSubmit).not.toHaveBeenCalled();
		},
	);

	it('preserves new attachments while a fork is waiting for settings', async () => {
		const { deps } = createDeps();
		deps.modelCatalog.supportsFork.mockReturnValue(true);
		const gate = Promise.withResolvers<boolean>();
		deps.pendingSettings.mockReturnValue(gate.promise);
		const chat = deps.sessions.byId['chat-1'];
		const text = '/fork Continue';
		deps.composerState.inputText = text;
		const result = new ConversationSlashCommandService(deps).dispatchSubmission({
			chatId: chat.id,
			chat,
			text,
			images: [],
			ownsComposer: true,
		});
		if (result.kind !== 'handled') throw new Error('Expected a fork command');
		deps.composerState.images = [new File([], 'attachment.txt')];
		gate.resolve(true);
		expect(await result.outcome).toBe('no-op');
		expect(mockForkRunChat).not.toHaveBeenCalled();
		expect(deps.composerState.clearAfterSubmit).not.toHaveBeenCalled();
	});

	it('rejects steering when the capability is absent or attachments are present', () => {
		const { deps, appendLocalNoticeForChat } = createDeps(createChat({ agentId: 'codex' }));
		const service = new ConversationSlashCommandService(deps);
		const input = {
			chatId: 'chat-1',
			chat: deps.sessions.byId['chat-1'],
			text: '/steer Focus here',
			images: [] as File[],
			ownsComposer: true,
		};

		expect(service.dispatchSubmission(input)).toEqual({ kind: 'handled', outcome: 'rejected' });
		expect(appendLocalNoticeForChat).toHaveBeenLastCalledWith(
			'chat-1',
			'error',
			'/steer is not supported by this agent.',
		);

		deps.modelCatalog.supportsSteering.mockReturnValue(true);
		input.images = [new File(['image'], 'capture.png', { type: 'image/png' })];
		expect(service.dispatchSubmission(input)).toEqual({ kind: 'handled', outcome: 'rejected' });
		expect(appendLocalNoticeForChat).toHaveBeenLastCalledWith(
			'chat-1',
			'error',
			'Remove attachments before steering the active turn.',
		);
	});

	it.each(['/rename Synthetic title', '/in 1h', '/fork'])('clears only the notices shown before %s', async (text) => {
		const { deps, noticesByChatId, clearLocalNoticesForChat } = createDeps();
		deps.modelCatalog.supportsFork.mockReturnValue(true);
		const chat = createChat({ status: 'running', isProcessing: true });
		deps.sessions.byId[chat.id] = chat;
		deps.chatState.appendLocalNoticeForChat(chat.id, 'error', 'earlier failure');
		await submitCommand(new ConversationSlashCommandService(deps), chat, text);
		expect(clearLocalNoticesForChat).toHaveBeenCalledExactlyOnceWith(chat.id, 1);
		expect(noticesByChatId[chat.id]).toHaveLength(text.startsWith('/rename') ? 1 : 2);
	});

	it('leaves notices alone for text that is not a command', () => {
		const { deps, clearLocalNoticesForChat } = createDeps();
		const chat = createChat();
		const result = new ConversationSlashCommandService(deps).dispatchSubmission({
			chatId: chat.id, chat, text: 'Synthetic message', images: [], ownsComposer: true,
		});
		expect(result.kind).toBe('continue');
		expect(clearLocalNoticesForChat).not.toHaveBeenCalled();
	});

	it('restores rename text and attachments when rename fails', async () => {
		const { deps, composerState } = createDeps();
		const image = new File(['image'], 'test.png', { type: 'image/png' });
		composerState.images = [image];
		deps.sessions.renameChat.mockResolvedValueOnce(false);

		await submitCommand(new ConversationSlashCommandService(deps), deps.sessions.byId['chat-1'], '/rename Renamed chat');

		expect(composerState.inputText).toBe('original command');
		expect(composerState.images).toEqual([image]);
		expect(composerState.restoreDraftIfRevision).toHaveReturnedWith(true);
	});

	it('does not overwrite text entered while a failed rename is pending', async () => {
		const { deps, composerState } = createDeps();
		const pending = Promise.withResolvers<boolean>();
		deps.sessions.renameChat.mockReturnValueOnce(pending.promise);
		const submission = submitCommand(new ConversationSlashCommandService(deps), deps.sessions.byId['chat-1'], '/rename Renamed chat');
		composerState.inputText = 'replacement draft';

		pending.resolve(false);
		await expect(submission).resolves.toBe('rejected');

		expect(composerState.inputText).toBe('replacement draft');
		expect(composerState.restoreDraftIfRevision).toHaveReturnedWith(false);
	});

	it('does not restore a failed rename after a type-delete cycle', async () => {
		const { deps, composerState } = createDeps();
		const pending = Promise.withResolvers<boolean>();
		deps.sessions.renameChat.mockReturnValueOnce(pending.promise);
		const submission = submitCommand(new ConversationSlashCommandService(deps), deps.sessions.byId['chat-1'], '/rename Renamed chat');
		composerState.inputText = 'temporary draft';
		composerState.inputText = '';

		pending.resolve(false);
		await expect(submission).resolves.toBe('rejected');

		expect(composerState.inputText).toBe('');
		expect(composerState.restoreDraftIfRevision).toHaveReturnedWith(false);
	});

	it('restores a failed rename to its source draft after switching chats', async () => {
		const { deps, composerState } = createDeps();
		const pending = Promise.withResolvers<boolean>();
		deps.sessions.renameChat.mockReturnValueOnce(pending.promise);
		const submission = submitCommand(new ConversationSlashCommandService(deps), deps.sessions.byId['chat-1'], '/rename Renamed chat');
		deps.sessions.selectedChatId = 'chat-2';

		pending.resolve(false);
		await expect(submission).resolves.toBe('rejected');

		expect(composerState.inputText).toBe('original command');
		expect(composerState.restoreDraftIfRevision).toHaveReturnedWith(true);
	});

	it('leaves former goal commands on the ordinary submission path', () => {
		const chat = createChat({ agentId: 'codex' });
		const { deps, composerState } = createDeps(chat);
		const service = new ConversationSlashCommandService(deps);

		expect(
			service.dispatchSubmission({
				chatId: chat.id,
				chat,
				text: '/goal pause',
				images: [],
				ownsComposer: true,
			}),
		).toEqual({ kind: 'continue', content: '/goal pause' });
		expect(composerState.clearAfterSubmit).not.toHaveBeenCalled();
	});

	it('claims a busy move command, clears immediately, and appends its source notice', async () => {
		const chat = createChat({ isProcessing: true, processingPhase: 'running' });
		const { deps, composerState, appendLocalNoticeForChat } = createDeps(chat);
		composerState.inputText = '/move top';
		const pending = Promise.withResolvers<Awaited<ReturnType<typeof deps.moveChatToBoundary>>>();
		deps.moveChatToBoundary.mockReturnValueOnce(pending.promise);

		const dispatch = new ConversationSlashCommandService(deps).dispatchSubmission({
			chatId: chat.id,
			chat,
			text: '/move top',
			images: [],
			ownsComposer: true,
		});

		expect(dispatch.kind).toBe('handled');
		expect(composerState.clearAfterSubmit).toHaveBeenCalledWith(chat.id);
		expect(composerState.inputText).toBe('');
		expect(deps.moveChatToBoundary).toHaveBeenCalledWith(chat.id, 'top');
		pending.resolve({ success: true, chatId: chat.id, orderGroup: 'normal', changed: true });
		if (dispatch.kind !== 'handled') throw new Error('move command was not handled');
		await expect(dispatch.outcome).resolves.toBe('accepted');

		expect(appendLocalNoticeForChat).toHaveBeenCalledWith(
			'chat-1',
			'info',
			'Moved this chat to the top of its section in Manual order.',
		);
		expect(deps.chatState.isUserScrolledUp).toBe(false);
		expect(deps.scrollToBottom).toHaveBeenCalledOnce();
		expect(mockScheduleChatPrompt).not.toHaveBeenCalled();
	});

	it('reports an unchanged bottom boundary without sending the command onward', async () => {
		const { deps, appendLocalNoticeForChat } = createDeps();
		deps.moveChatToBoundary.mockResolvedValueOnce({
			success: true,
			chatId: 'chat-1',
			orderGroup: 'archived',
			changed: false,
		});

		const dispatch = new ConversationSlashCommandService(deps).dispatchSubmission({
			chatId: 'chat-1',
			chat: deps.sessions.byId['chat-1'],
			text: '/MOVE BOTTOM ',
			images: [],
			ownsComposer: true,
		});

		expect(dispatch.kind).toBe('handled');
		if (dispatch.kind !== 'handled') throw new Error('move command was not handled');
		await expect(dispatch.outcome).resolves.toBe('accepted');
		expect(appendLocalNoticeForChat).toHaveBeenCalledWith(
			'chat-1',
			'info',
			'This chat is already at the bottom of its section in Manual order.',
		);
	});

	it('rejects move arguments, drafts, and attachments before clearing or mutating', async () => {
		for (const input of [
			{ text: '/move top later', chat: createChat(), images: [] },
			{ text: '/move top', chat: createChat({ status: 'draft' }), images: [] },
			{
				text: '/move bottom',
				chat: createChat(),
				images: [new File(['image'], 'test.png', { type: 'image/png' })],
			},
		]) {
			const { deps, composerState } = createDeps(input.chat);
			const dispatch = new ConversationSlashCommandService(deps).dispatchSubmission({
				chatId: input.chat.id,
				chat: input.chat,
				text: input.text,
				images: input.images,
				ownsComposer: true,
			});

			expect(dispatch.kind).toBe('handled');
			if (dispatch.kind !== 'handled') throw new Error('move command was not handled');
			await expect(dispatch.outcome).resolves.toBe('rejected');
			expect(composerState.clearAfterSubmit).not.toHaveBeenCalled();
			expect(deps.moveChatToBoundary).not.toHaveBeenCalled();
		}
	});

	it('restores a failed move only while the source composer remains untouched', async () => {
		const { deps, composerState } = createDeps();
		composerState.inputText = '/move top';
		deps.moveChatToBoundary.mockResolvedValueOnce(null);

		const result = await submitCommand(new ConversationSlashCommandService(deps), deps.sessions.byId['chat-1'], '/move top');

		expect(result).toBe('rejected');
		expect(composerState.inputText).toBe('/move top');
		expect(composerState.restoreDraftIfRevision).toHaveReturnedWith(true);
	});

	it('does not restore a failed move over newly entered text', async () => {
		const { deps, composerState } = createDeps();
		composerState.inputText = '/move top';
		const pending = Promise.withResolvers<null>();
		deps.moveChatToBoundary.mockReturnValueOnce(pending.promise);
		const submission = submitCommand(new ConversationSlashCommandService(deps), deps.sessions.byId['chat-1'], '/move top');
		composerState.inputText = 'new draft';

		pending.resolve(null);
		await submission;

		expect(composerState.inputText).toBe('new draft');
		expect(composerState.restoreDraftIfRevision).toHaveReturnedWith(false);
	});

	it('does not restore an older failed command after a newer submission clears the composer', async () => {
		const { deps, composerState } = createDeps();
		const first = Promise.withResolvers<Awaited<ReturnType<typeof deps.moveChatToBoundary>>>();
		const second = Promise.withResolvers<Awaited<ReturnType<typeof deps.moveChatToBoundary>>>();
		deps.moveChatToBoundary.mockReturnValueOnce(first.promise).mockReturnValueOnce(second.promise);
		const service = new ConversationSlashCommandService(deps);

		composerState.inputText = '/move top';
		const firstSubmission = submitCommand(service, deps.sessions.byId['chat-1'], '/move top');
		composerState.inputText = '/move bottom';
		const secondSubmission = submitCommand(service, deps.sessions.byId['chat-1'], '/move bottom');

		first.resolve(null);
		await expect(firstSubmission).resolves.toBe('rejected');
		expect(composerState.inputText).toBe('');
		expect(composerState.restoreDraftIfRevision).toHaveReturnedWith(false);

		second.resolve({ success: true, chatId: 'chat-1', orderGroup: 'normal', changed: true });
		await expect(secondSubmission).resolves.toBe('accepted');
		expect(composerState.inputText).toBe('');
	});

	it('appends a successful move notice to the source chat without scrolling after switching away', async () => {
		const { deps, composerState, noticesByChatId } = createDeps();
		composerState.inputText = '/move bottom';
		const pending = Promise.withResolvers<Awaited<ReturnType<typeof deps.moveChatToBoundary>>>();
		deps.moveChatToBoundary.mockReturnValueOnce(pending.promise);
		const service = new ConversationSlashCommandService(deps);
		const submission = submitCommand(service, deps.sessions.byId['chat-1'], '/move bottom');
		deps.sessions.selectedChatId = 'chat-2';
		deps.chatState.activeChatId = 'chat-2';

		pending.resolve({ success: true, chatId: 'chat-1', orderGroup: 'normal', changed: true });
		await expect(submission).resolves.toBe('accepted');

		expect(noticesByChatId['chat-1']).toEqual([
			{
				noticeType: 'info',
				content: 'Moved this chat to the bottom of its section in Manual order.',
			},
		]);
		expect(noticesByChatId['chat-2']).toBeUndefined();
		expect(deps.scrollToBottom).not.toHaveBeenCalled();
		expect(deps.chatState.isUserScrolledUp).toBe(true);
		expect(composerState.inputText).toBe('');
	});

	it('restores a failed move to the source draft without scrolling after switching away', async () => {
		const { deps, composerState, noticesByChatId } = createDeps();
		composerState.inputText = '/move top';
		const pending = Promise.withResolvers<Awaited<ReturnType<typeof deps.moveChatToBoundary>>>();
		deps.moveChatToBoundary.mockReturnValueOnce(pending.promise);
		const service = new ConversationSlashCommandService(deps);
		const submission = submitCommand(service, deps.sessions.byId['chat-1'], '/move top');
		deps.sessions.selectedChatId = 'chat-2';
		deps.chatState.activeChatId = 'chat-2';

		pending.resolve(null);
		await expect(submission).resolves.toBe('rejected');

		expect(composerState.inputText).toBe('/move top');
		expect(composerState.restoreDraftIfRevision).toHaveBeenCalledWith(
			'chat-1',
			expect.any(Number),
			'/move top',
			[],
		);
		expect(noticesByChatId['chat-2']).toBeUndefined();
		expect(deps.scrollToBottom).not.toHaveBeenCalled();
		expect(deps.chatState.isUserScrolledUp).toBe(true);
	});

	it('sends a move validation failure notice to the command chat when another chat is selected', async () => {
		const { deps, noticesByChatId } = createDeps();
		deps.sessions.selectedChatId = 'chat-2';
		deps.chatState.activeChatId = 'chat-2';

		await expect(
			submitCommand(new ConversationSlashCommandService(deps), deps.sessions.byId['chat-1'], '/move later', false),
		).resolves.toBe('rejected');

		expect(noticesByChatId['chat-1']).toEqual([
			{ noticeType: 'error', content: 'Use /move top or /move bottom.' },
		]);
		expect(noticesByChatId['chat-2']).toBeUndefined();
		expect(deps.scrollToBottom).not.toHaveBeenCalled();
		expect(deps.chatState.isUserScrolledUp).toBe(true);
	});

	it('does not clear or restore a composer the source submission does not own', async () => {
		const { deps, composerState } = createDeps();
		composerState.inputText = 'other chat draft';
		deps.moveChatToBoundary.mockResolvedValueOnce(null);

		await submitCommand(new ConversationSlashCommandService(deps), deps.sessions.byId['chat-1'], '/move top', false);

		expect(composerState.inputText).toBe('other chat draft');
		expect(composerState.clearAfterSubmit).not.toHaveBeenCalled();
		expect(composerState.restoreDraftIfRevision).not.toHaveBeenCalled();
	});

	it('adds normalized unique tags without resending existing tags', async () => {
		const chat = createChat({ tags: ['existing', 'review'] });
		const { deps, composerState, appendLocalNoticeForChat } = createDeps(chat);
		composerState.inputText = '/tag add existing Urgent urgent';

		const dispatch = new ConversationSlashCommandService(deps).dispatchSubmission({
			chatId: chat.id,
			chat,
			text: composerState.inputText,
			images: [],
			ownsComposer: true,
		});

		expect(dispatch.kind).toBe('handled');
		if (dispatch.kind !== 'handled') throw new Error('tag command was not handled');
		await expect(dispatch.outcome).resolves.toBe('accepted');
		expect(deps.sessions.applyChatTagDelta).toHaveBeenCalledWith({
			chatId: chat.id,
			addTags: ['existing', 'urgent'],
		});
		expect(appendLocalNoticeForChat).toHaveBeenCalledWith('chat-1', 'info', 'Added tags: urgent.');
		expect(deps.scrollToBottom).toHaveBeenCalledOnce();
		expect(deps.chatState.isUserScrolledUp).toBe(false);
		expect(composerState.inputText).toBe('');
	});

	it('routes tag success and failure notices to the source chat without scrolling after switching away', async () => {
		for (const outcome of ['success', 'failure'] as const) {
			const chat = createChat({ tags: ['existing'] });
			const { deps, composerState, noticesByChatId } = createDeps(chat);
			composerState.inputText = '/tag add urgent';
			const pending = Promise.withResolvers<Awaited<ReturnType<typeof deps.sessions.applyChatTagDelta>>>();
			deps.sessions.applyChatTagDelta.mockReturnValueOnce(pending.promise);

			const submission = submitCommand(new ConversationSlashCommandService(deps), chat, '/tag add urgent');
			deps.sessions.selectedChatId = 'chat-2';
			deps.chatState.activeChatId = 'chat-2';

			if (outcome === 'success') {
				pending.resolve({
					success: true,
					chatId: chat.id,
					tags: ['existing', 'urgent'],
					addedTags: ['urgent'],
					removedTags: [],
				});
				await expect(submission).resolves.toBe('accepted');
			} else {
				pending.reject(new Error('save failed'));
				await expect(submission).resolves.toBe('rejected');
			}

			expect(noticesByChatId['chat-1']).toEqual([
				outcome === 'success'
					? { noticeType: 'info', content: 'Added tags: urgent.' }
					: { noticeType: 'error', content: 'Failed to update chat tags.' },
			]);
			expect(noticesByChatId['chat-2']).toBeUndefined();
			expect(deps.scrollToBottom).not.toHaveBeenCalled();
			expect(deps.chatState.isUserScrolledUp).toBe(true);
		}
	});

	it('lets the server confirm adding only existing tags', async () => {
		const chat = createChat({ tags: ['existing'] });
		const { deps, appendLocalNoticeForChat } = createDeps(chat);

		const result = await submitCommand(new ConversationSlashCommandService(deps), chat, '/tag add existing');

		expect(result).toBe('accepted');
		expect(deps.sessions.applyChatTagDelta).toHaveBeenCalledWith({
			chatId: chat.id,
			addTags: ['existing'],
		});
		expect(appendLocalNoticeForChat).toHaveBeenCalledWith(
			'chat-1',
			'info',
			'Tags are already up to date.',
		);
	});

	it('serializes overlapping tag additions and rebases the second mutation', async () => {
		const chat = createChat();
		const { deps, composerState, appendLocalNoticeForChat } = createDeps(chat);
		const first = Promise.withResolvers<void>();
		deps.sessions.applyChatTagDelta
			.mockImplementationOnce(async (request) => {
				await first.promise;
				deps.sessions.byId[request.chatId] = {
					...deps.sessions.byId[request.chatId],
					tags: ['alpha'],
				};
				return {
					success: true,
					chatId: request.chatId,
					tags: ['alpha'],
					addedTags: ['alpha'],
					removedTags: [],
				};
			})
			.mockImplementationOnce(async (request) => {
				expect(appendLocalNoticeForChat).toHaveBeenCalledWith('chat-1', 'info', 'Added tags: alpha.');
				deps.sessions.byId[request.chatId] = {
					...deps.sessions.byId[request.chatId],
					tags: ['alpha', 'beta'],
				};
				return {
					success: true,
					chatId: request.chatId,
					tags: ['alpha', 'beta'],
					addedTags: ['beta'],
					removedTags: [],
				};
			});
		const service = new ConversationSlashCommandService(deps);

		composerState.inputText = '/tag add alpha';
		const addAlpha = submitCommand(service, chat, '/tag add alpha');
		composerState.inputText = '/tag add beta';
		const addBeta = submitCommand(service, chat, '/tag add beta');

		await Promise.resolve();
		expect(deps.sessions.applyChatTagDelta).toHaveBeenCalledTimes(1);
		first.resolve();
		await expect(Promise.all([addAlpha, addBeta])).resolves.toEqual(['accepted', 'accepted']);
		expect(deps.sessions.applyChatTagDelta).toHaveBeenNthCalledWith(2, {
			chatId: chat.id,
			addTags: ['beta'],
		});
		expect(deps.sessions.byId[chat.id].tags).toEqual(['alpha', 'beta']);
		expect(appendLocalNoticeForChat).toHaveBeenCalledWith('chat-1', 'info', 'Added tags: alpha.');
		expect(appendLocalNoticeForChat).toHaveBeenCalledWith('chat-1', 'info', 'Added tags: beta.');
	});

	it('rebases a queued tag removal after an overlapping addition', async () => {
		const chat = createChat({ tags: ['existing'] });
		const { deps } = createDeps(chat);
		const first = Promise.withResolvers<void>();
		deps.sessions.applyChatTagDelta
			.mockImplementationOnce(async (request) => {
				await first.promise;
				deps.sessions.byId[request.chatId] = {
					...deps.sessions.byId[request.chatId],
					tags: ['existing', 'urgent'],
				};
				return {
					success: true,
					chatId: request.chatId,
					tags: ['existing', 'urgent'],
					addedTags: ['urgent'],
					removedTags: [],
				};
			})
			.mockImplementationOnce(async (request) => {
				deps.sessions.byId[request.chatId] = {
					...deps.sessions.byId[request.chatId],
					tags: ['urgent'],
				};
				return {
					success: true,
					chatId: request.chatId,
					tags: ['urgent'],
					addedTags: [],
					removedTags: ['existing'],
				};
			});
		const service = new ConversationSlashCommandService(deps);

		const addition = submitCommand(service, chat, '/tag add urgent');
		const removal = submitCommand(service, chat, '/tag rm existing');

		first.resolve();
		await expect(Promise.all([addition, removal])).resolves.toEqual(['accepted', 'accepted']);
		expect(deps.sessions.applyChatTagDelta).toHaveBeenNthCalledWith(2, {
			chatId: chat.id,
			removeTags: ['existing'],
		});
		expect(deps.sessions.byId[chat.id].tags).toEqual(['urgent']);
	});

	it('continues a queued tag mutation after the preceding mutation fails', async () => {
		const chat = createChat();
		const { deps, composerState, appendLocalNoticeForChat } = createDeps(chat);
		const first = Promise.withResolvers<void>();
		deps.sessions.applyChatTagDelta.mockImplementationOnce(async () => {
			await first.promise;
			throw new Error('save failed');
		});
		const service = new ConversationSlashCommandService(deps);

		composerState.inputText = '/tag add alpha';
		const addAlpha = submitCommand(service, chat, '/tag add alpha');
		composerState.inputText = '/tag add beta';
		const addBeta = submitCommand(service, chat, '/tag add beta');

		first.resolve();
		await expect(Promise.all([addAlpha, addBeta])).resolves.toEqual(['rejected', 'accepted']);
		expect(deps.sessions.applyChatTagDelta).toHaveBeenNthCalledWith(2, {
			chatId: chat.id,
			addTags: ['beta'],
		});
		expect(deps.sessions.byId[chat.id].tags).toEqual(['beta']);
		expect(composerState.inputText).toBe('');
		expect(composerState.restoreDraftIfRevision).toHaveReturnedWith(false);
		expect(appendLocalNoticeForChat).toHaveBeenCalledWith(
			'chat-1',
			'error',
			'Failed to update chat tags.',
		);
	});

	it('reports an ambiguous tag outcome as requiring durability confirmation', async () => {
		const chat = createChat();
		const { deps, appendLocalNoticeForChat } = createDeps(chat);
		deps.sessions.applyChatTagDelta.mockRejectedValue(
			new ApiError(503, 'Confirmation required', 'CHAT_TAG_SAVE_UNKNOWN'),
		);
		deps.sessions.tagReconciliationKind.mockReturnValue('durability');

		const result = await submitCommand(new ConversationSlashCommandService(deps), chat, '/tag add urgent');

		expect(result).toBe('rejected');
		expect(appendLocalNoticeForChat).toHaveBeenCalledWith(
			'chat-1',
			'error',
			'Garcon could not confirm whether the tag change was saved. Confirm the saved tags before editing again.',
		);
	});

	it('reports when an earlier reconciliation blocks the tag command before dispatch', async () => {
		const chat = createChat();
		const { deps, appendLocalNoticeForChat } = createDeps(chat);
		deps.sessions.applyChatTagDelta.mockRejectedValue(
			new ChatTagMutationBlockedError('committed-refresh'),
		);
		deps.sessions.tagReconciliationKind.mockReturnValue('committed-refresh');

		const result = await submitCommand(new ConversationSlashCommandService(deps), chat, '/tag add urgent');

		expect(result).toBe('rejected');
		expect(appendLocalNoticeForChat).toHaveBeenCalledWith(
			'chat-1',
			'error',
			'This tag change was not submitted because an earlier tag change still needs attention. Refresh or confirm the saved tags before trying again.',
		);
	});

	it('removes existing tags and ignores requested tags that are absent', async () => {
		const chat = createChat({ tags: ['existing', 'urgent'] });
		const { deps, appendLocalNoticeForChat } = createDeps(chat);

		const result = await submitCommand(new ConversationSlashCommandService(deps), chat, '/tag rm existing missing');

		expect(result).toBe('accepted');
		expect(deps.sessions.applyChatTagDelta).toHaveBeenCalledWith({
			chatId: chat.id,
			removeTags: ['existing', 'missing'],
		});
		expect(appendLocalNoticeForChat).toHaveBeenCalledWith(
			'chat-1',
			'info',
			'Removed tags: existing.',
		);
	});

	it('lets the server confirm removing only absent tags', async () => {
		const chat = createChat({ tags: ['existing'] });
		const { deps, appendLocalNoticeForChat } = createDeps(chat);

		const result = await submitCommand(new ConversationSlashCommandService(deps), chat, '/tag rm missing');

		expect(result).toBe('accepted');
		expect(deps.sessions.applyChatTagDelta).toHaveBeenCalledWith({
			chatId: chat.id,
			removeTags: ['missing'],
		});
		expect(appendLocalNoticeForChat).toHaveBeenCalledWith(
			'chat-1',
			'info',
			'Tags are already up to date.',
		);
	});

	it('rejects invalid tag syntax and attachments before clearing or mutating', async () => {
		for (const input of [
			{ text: '/tag add', images: [] },
			{
				text: '/tag add urgent',
				images: [new File(['image'], 'test.png', { type: 'image/png' })],
			},
		]) {
			const { deps, composerState } = createDeps();
			const dispatch = new ConversationSlashCommandService(deps).dispatchSubmission({
				chatId: 'chat-1',
				chat: deps.sessions.byId['chat-1'],
				text: input.text,
				images: input.images,
				ownsComposer: true,
			});

			expect(dispatch.kind).toBe('handled');
			if (dispatch.kind !== 'handled') throw new Error('tag command was not handled');
			await expect(dispatch.outcome).resolves.toBe('rejected');
			expect(composerState.clearAfterSubmit).not.toHaveBeenCalled();
			expect(deps.sessions.applyChatTagDelta).not.toHaveBeenCalled();
		}
	});

	it('restores a failed tag command while its composer remains untouched', async () => {
		const chat = createChat({ tags: ['existing'] });
		const { deps, composerState } = createDeps(chat);
		composerState.inputText = '/tag add urgent';
		deps.sessions.applyChatTagDelta.mockRejectedValueOnce(new Error('save failed'));

		const result = await submitCommand(new ConversationSlashCommandService(deps), chat, '/tag add urgent');

		expect(result).toBe('rejected');
		expect(composerState.inputText).toBe('/tag add urgent');
		expect(composerState.restoreDraftIfRevision).toHaveReturnedWith(true);
	});

	it('leaves a similar slash token for ordinary submission', () => {
		const { deps } = createDeps();

		expect(
			new ConversationSlashCommandService(deps).dispatchSubmission({
				chatId: 'chat-1',
				chat: deps.sessions.byId['chat-1'],
				text: '/move-to-top',
				images: [],
				ownsComposer: true,
			}),
		).toEqual({
			kind: 'continue',
			content: '/move-to-top',
		});
	});

	it('deduplicates an in-flight schedule and restores a failed command', async () => {
		const { deps, composerState, appendLocalNoticeForChat } = createDeps();
		const pending = Promise.withResolvers<Awaited<ReturnType<typeof scheduleChatPrompt>>>();
		mockScheduleChatPrompt.mockReturnValueOnce(pending.promise);
		const service = new ConversationSlashCommandService(deps);

		const first = submitCommand(service, deps.sessions.byId['chat-1'], '/in 1m Continue');
		const second = submitCommand(service, deps.sessions.byId['chat-1'], '/in 1m Continue');

		expect(mockScheduleChatPrompt).toHaveBeenCalledTimes(1);
		pending.reject(new Error('storage unavailable'));
		await Promise.all([first, second]);
		expect(composerState.inputText).toBe('original command');
		expect(composerState.restoreDraftIfRevision).toHaveReturnedWith(true);
		expect(appendLocalNoticeForChat).toHaveBeenCalledWith(
			'chat-1',
			'error',
			expect.stringContaining('storage unavailable'),
		);

		composerState.inputText = '/in 1m Continue';
		mockScheduleChatPrompt.mockResolvedValueOnce({
			success: true,
			scheduledPrompt: {
				id: 'prompt-1',
				enabled: true,
				schedule: { type: 'once', nextRunAt: '2030-01-01T09:00:00.000Z' },
				target: { type: 'existing-chat', chatId: 'chat-1', busyBehavior: 'skip' },
				prompt: 'Continue',
				createdAt: '2029-01-01T00:00:00.000Z',
				updatedAt: '2029-01-01T00:00:00.000Z',
			},
			snapshot: { revision: 1, prompts: [], runLog: [] },
		});
		await expect(
			submitCommand(service, deps.sessions.byId['chat-1'], '/in 1m Continue'),
		).resolves.toBe('accepted');
		expect(mockScheduleChatPrompt).toHaveBeenCalledTimes(2);
	});

	it('keeps an unconfirmed schedule command as a notice, not a resubmittable draft, across chat switches', async () => {
		const { deps, composerState, appendLocalNoticeForChat } = createDeps();
		const pending = Promise.withResolvers<Awaited<ReturnType<typeof scheduleChatPrompt>>>();
		mockScheduleChatPrompt.mockReturnValueOnce(pending.promise);
		const service = new ConversationSlashCommandService(deps);
		const submitted = submitCommand(service, deps.sessions.byId['chat-1'], '/in 1m Continue');
		deps.chatState.activeChatId = 'chat-2';
		pending.reject(new ApiMutationOutcomeUnknownError('Unknown'));
		expect(await submitted).toBe('unknown');
		expect(composerState.restoreDraftIfRevision).not.toHaveBeenCalled();
		expect(composerState.inputText).toBe('');
		expect(appendLocalNoticeForChat).toHaveBeenCalledWith(
			'chat-1',
			'error',
			expect.stringContaining('/in 1m Continue'),
		);
		expect(mockScheduleChatPrompt).toHaveBeenCalledOnce();
	});

	it('reports a successful schedule only in its still-active chat', async () => {
		const { deps, appendLocalNoticeForChat } = createDeps();
		mockScheduleChatPrompt.mockResolvedValueOnce({
			success: true,
			scheduledPrompt: {
				id: 'prompt-1',
				enabled: true,
				schedule: { type: 'once', nextRunAt: '2030-01-01T09:00:00.000Z' },
				target: { type: 'existing-chat', chatId: 'chat-1', busyBehavior: 'skip' },
				prompt: 'Continue',
				createdAt: '2029-01-01T00:00:00.000Z',
				updatedAt: '2029-01-01T00:00:00.000Z',
			},
			snapshot: { revision: 1, prompts: [], runLog: [] },
		});

		await submitCommand(new ConversationSlashCommandService(deps), deps.sessions.byId['chat-1'], '/in 1m Continue');

		expect(appendLocalNoticeForChat).toHaveBeenCalledWith(
			'chat-1',
			'info',
			expect.stringContaining('Prompt scheduled for'),
		);
		expect(deps.chatState.isUserScrolledUp).toBe(false);
		expect(deps.scrollToBottom).toHaveBeenCalled();
	});

	it('routes schedule success and failure notices to the source chat without scrolling after switching away', async () => {
		for (const outcome of ['success', 'failure'] as const) {
			const { deps, composerState, noticesByChatId } = createDeps();
			composerState.inputText = '/in 1m Continue';
			const pending = Promise.withResolvers<Awaited<ReturnType<typeof scheduleChatPrompt>>>();
			mockScheduleChatPrompt.mockReturnValueOnce(pending.promise);

			const submission = submitCommand(new ConversationSlashCommandService(deps), deps.sessions.byId['chat-1'], '/in 1m Continue');
			deps.sessions.selectedChatId = 'chat-2';
			deps.chatState.activeChatId = 'chat-2';

			if (outcome === 'success') {
				pending.resolve({
					success: true,
					scheduledPrompt: {
						id: 'prompt-1',
						enabled: true,
						schedule: { type: 'once', nextRunAt: '2030-01-01T09:00:00.000Z' },
						target: { type: 'existing-chat', chatId: 'chat-1', busyBehavior: 'skip' },
						prompt: 'Continue',
						createdAt: '2029-01-01T00:00:00.000Z',
						updatedAt: '2029-01-01T00:00:00.000Z',
					},
					snapshot: { revision: 1, prompts: [], runLog: [] },
				});
				await expect(submission).resolves.toBe('accepted');
				expect(noticesByChatId['chat-1']).toEqual([
					{
						noticeType: 'info',
						content: expect.stringContaining('Prompt scheduled for'),
					},
				]);
			} else {
				pending.reject(new Error('storage unavailable'));
				await expect(submission).resolves.toBe('rejected');
				expect(noticesByChatId['chat-1']).toEqual([
					{
						noticeType: 'error',
						content: expect.stringContaining('storage unavailable'),
					},
				]);
				expect(composerState.restoreDraftIfRevision).toHaveBeenCalledOnce();
				expect(composerState.restoreDraftIfRevision).toHaveBeenCalledWith(
					'chat-1',
					expect.any(Number),
					'/in 1m Continue',
					[],
				);
				expect(composerState.inputText).toBe('/in 1m Continue');
			}
			expect(noticesByChatId['chat-2']).toBeUndefined();
			expect(deps.scrollToBottom).not.toHaveBeenCalled();
			expect(deps.chatState.isUserScrolledUp).toBe(true);
		}
	});

	it('restores the compact draft and reports a late failure to the source chat', async () => {
		const { deps, composerState, appendLocalNoticeForChat } = createDeps();
		const pending = Promise.withResolvers<Awaited<ReturnType<typeof compactChat>>>();
		mockCompactChat.mockReturnValueOnce(pending.promise);

		const outcome = new ConversationSlashCommandService(deps).submitCompactCommand(
			'chat-1',
			deps.sessions.byId['chat-1'],
			'keep decisions',
			true,
		);
		deps.sessions.selectedChatId = 'other-chat';
		pending.reject(new Error('compact unavailable'));
		expect(await outcome).toBe('rejected');

		expect(composerState.inputText).toBe('original command');
		expect(composerState.restoreDraftIfRevision).toHaveReturnedWith(true);
		expect(appendLocalNoticeForChat).toHaveBeenCalledWith(
			'chat-1',
			'error',
			expect.stringContaining('compact unavailable'),
		);
	});

	it('forks and runs with confirmed settings beside the source chat after settlement', async () => {
		const chat = createChat({
			agentId: 'codex',
			model: 'previous-model',
			agentSettings: { ownerId: 'codex', schemaVersion: 1, values: { speed: 'fast' } },
		});
		const { deps } = createDeps(chat);
		deps.modelCatalog.supportsFork.mockReturnValue(true);
		const gate = Promise.withResolvers<boolean>();
		deps.pendingSettings.mockReturnValue(gate.promise);
		const forked = createServerEntry('chat-2');
		mockForkRunChat.mockResolvedValueOnce({
			success: true,
			commandType: 'fork-run',
			clientRequestId: 'request-1',
			chatId: 'chat-2',
			turnId: 'turn-1',
			status: 'accepted',
			acceptedAt: '2026-07-14T00:00:00.000Z',
			chat: forked,
		});

		const dispatch = new ConversationSlashCommandService(deps).dispatchSubmission({
			chatId: chat.id,
			chat,
			text: '/fork continue here',
			images: [],
			ownsComposer: true,
		});
		expect(mockForkRunChat).not.toHaveBeenCalled();
		const confirmed = {
			...chat,
			model: 'confirmed-model',
			agentSettings: { ...chat.agentSettings, values: { speed: 'ultrafast' } },
		};
		deps.sessions.byId[chat.id] = confirmed;
		gate.resolve(true);
		if (dispatch.kind !== 'handled') throw new Error('Expected a fork command');
		expect(await dispatch.outcome).toBe('accepted');

		expect(mockForkRunChat.mock.calls[0][0]).toStrictEqual({
			sourceChatId: chat.id,
			chatId: expect.any(String),
			clientRequestId: expect.any(String),
			clientMessageId: expect.any(String),
			command: 'continue here',
			images: undefined,
			expectedSource: {
				agentId: 'codex',
				agentOwnershipEpoch: 'epoch-1',
				transcriptViewId: 'view-1',
				executorId: 'local',
				projectPath: chat.projectPath,
				permissionMode: chat.permissionMode,
				model: confirmed.model,
				apiProviderId: null,
				modelEndpointId: null,
				modelProtocol: null,
				providerRevision: null,
			},
		});
		expect(deps.sessions.upsertServerChat).toHaveBeenCalledWith(forked);
		expect(deps.navigation.openForkedChat).toHaveBeenCalledWith('chat-2', 'chat-1');
		expect(deps.navigation.navigateToChat).not.toHaveBeenCalled();
		expect(deps.sessions.setSelectedChatId).not.toHaveBeenCalled();
		expect(deps.beginTurn).toHaveBeenCalledWith('chat-2');
	});

	it('resolves fork capabilities and models from the target chat executor rather than the selected chat', async () => {
		const executorId = '22222222-2222-4222-8222-222222222222';
		const chat = createChat({
			executorId,
			model: 'remote-model',
			apiProviderId: 'remote-provider',
			modelEndpointId: 'remote-endpoint',
			modelProtocol: 'openai-compatible',
		});
		const { deps } = createDeps(chat);
		deps.sessions.selectedChatId = 'another-chat';
		const remoteCatalog = {
			...deps.modelCatalog,
			supportsFork: vi.fn(() => true),
			apiProviderCatalog: [{ id: 'remote-provider', revision: 7 }],
		};
		deps.modelCatalogForExecutor.mockImplementation((id) =>
			id === executorId ? remoteCatalog : deps.modelCatalog,
		);
		mockForkRunChat.mockResolvedValueOnce({
			success: true,
			commandType: 'fork-run',
			clientRequestId: 'request-1',
			chatId: 'chat-2',
			turnId: 'turn-1',
			status: 'accepted',
			acceptedAt: '2026-07-14T00:00:00.000Z',
			chat: createServerEntry('chat-2'),
		});
		const result = new ConversationSlashCommandService(deps).dispatchSubmission({
			chatId: chat.id,
			chat,
			text: '/fork Continue remotely',
			images: [],
			ownsComposer: false,
		});
		expect(result.kind).toBe('handled');
		if (result.kind !== 'handled') throw new Error('Fork was not handled');
		expect(await result.outcome).toBe('accepted');
		expect(deps.chatState.getCursorForChat).toHaveBeenCalledWith(chat.id);
		expect(mockForkRunChat.mock.calls[0][0].expectedSource).toMatchObject({
			executorId,
			model: 'remote-model',
			apiProviderId: 'remote-provider',
			modelEndpointId: 'remote-endpoint',
			modelProtocol: 'openai-compatible',
			providerRevision: 7,
		});
		expect(deps.modelCatalog.supportsFork).not.toHaveBeenCalled();
	});

	it.each(['ownership', 'view', 'provider', 'validation', 'revision'] as const)(
		'keeps the draft and refreshes when fork source %s is unavailable',
		async (missing) => {
			const chat = createChat({
				agentOwnershipEpoch: missing === 'ownership' ? null : 'epoch-1',
				model: 'model',
				apiProviderId: 'provider',
				modelEndpointId: 'endpoint',
				modelProtocol: 'openai-compatible',
			});
			const { deps, cursor, composerState } = createDeps(chat);
			if (missing === 'view') cursor.transcriptViewId = '';
			deps.modelCatalog.isValidated = missing !== 'validation';
			if (missing !== 'provider') {
				deps.modelCatalog.apiProviderCatalog = [
					{ id: 'provider', revision: missing === 'revision' ? 0 : 3 },
				];
			}
			const service = new ConversationSlashCommandService(deps);
			expect(await service.submitForkCommand(chat.id, chat, 'continue', [], true)).toBe('rejected');
			expect(mockForkRunChat).not.toHaveBeenCalled();
			expect(composerState.clearAfterSubmit).not.toHaveBeenCalled();
			expect(deps.refreshForkSource).toHaveBeenCalledWith(chat.id, 'local');
		},
	);

	it.each([
		{ name: 'no saved model', model: null, expected: '' },
		{ name: 'an untrimmed model', model: ' sonnet ', expected: ' sonnet ' },
	])(
		'sends a fork source with $name verbatim as the expected model',
		async ({ model, expected }) => {
			const chat = createChat({ model });
			const { deps } = createDeps(chat);
			mockForkRunChat.mockResolvedValueOnce({
				success: true,
				commandType: 'fork-run',
				clientRequestId: 'request-1',
				chatId: 'chat-2',
				turnId: 'turn-1',
				status: 'accepted',
				acceptedAt: '2026-07-14T00:00:00.000Z',
				chat: createServerEntry('chat-2'),
			});
			const service = new ConversationSlashCommandService(deps);
			expect(await service.submitForkCommand(chat.id, chat, 'continue', [], true)).toBe('accepted');
			expect(deps.refreshForkSource).not.toHaveBeenCalled();
			expect(mockForkRunChat.mock.calls[0][0].expectedSource?.model).toBe(expected);
		},
	);

	it('still refreshes a modelless fork source when another displayed setting is unavailable', async () => {
		const chat = createChat({ model: null, agentOwnershipEpoch: null });
		const { deps, composerState } = createDeps(chat);
		const service = new ConversationSlashCommandService(deps);
		expect(await service.submitForkCommand(chat.id, chat, 'continue', [], true)).toBe('rejected');
		expect(mockForkRunChat).not.toHaveBeenCalled();
		expect(composerState.clearAfterSubmit).not.toHaveBeenCalled();
		expect(deps.refreshForkSource).toHaveBeenCalledWith(chat.id, 'local');
	});

	it('pins the source before attachment preparation and rereads it only on explicit retry', async () => {
		const chat = createChat();
		const { deps, cursor, composerState, appendLocalNoticeForChat } = createDeps(chat);
		const service = new ConversationSlashCommandService(deps);
		const images = [new File(['image'], 'example.png', { type: 'image/png' })];
		composerState.inputText = '/fork continue';
		composerState.images = images;
		mockForkRunChat.mockRejectedValueOnce(new ApiError(409, 'changed', 'STALE_CHAT_OWNERSHIP'));
		const result = service.submitForkCommand(chat.id, chat, 'continue', images, true);
		chat.model = 'new-model';
		cursor.transcriptViewId = 'view-2';
		expect(await result).toBe('rejected');
		expect(mockForkRunChat).toHaveBeenCalledOnce();
		const first = mockForkRunChat.mock.calls[0][0];
		expect(first.expectedSource).toMatchObject({ model: 'sonnet', transcriptViewId: 'view-1' });
		expect(composerState.inputText).toBe('/fork continue');
		expect(composerState.images).toEqual(images);
		expect(appendLocalNoticeForChat).toHaveBeenLastCalledWith(
			'chat-1',
			'error',
			expect.stringContaining('retry /fork'),
		);
		expect(deps.refreshForkSource).toHaveBeenCalledWith(chat.id, 'local');
		mockForkRunChat.mockRejectedValueOnce(new ApiError(409, 'changed', 'STALE_TRANSCRIPT_VIEW'));
		await service.submitForkCommand(chat.id, chat, 'continue', images, true);
		const retry = mockForkRunChat.mock.calls[1][0];
		expect(retry.expectedSource).toMatchObject({ model: 'new-model', transcriptViewId: 'view-2' });
		expect(retry.clientRequestId).not.toBe(first.clientRequestId);
		expect(retry.images).toEqual(first.images);
	});

	it('asks before a fork run falls back and repeats it with the same command identities', async () => {
		const { deps, cursor } = createDeps();
		const images = [new File(['image'], 'example.png', { type: 'image/png' })];
		deps.confirmHandoffFork.mockImplementationOnce(async () => {
			cursor.transcriptViewId = 'new-view';
			deps.sessions.byId['chat-1'].model = 'new-model';
			return true;
		});
		const forked = createServerEntry('chat-2');
		mockForkRunChat
			.mockRejectedValueOnce(
				new ApiError(
					409,
					'The native fork is not materialized yet',
					'TRANSCRIPT_NOT_YET_PERSISTED',
					undefined,
					true,
				),
			)
			.mockResolvedValueOnce({
				success: true,
				commandType: 'fork-run',
				clientRequestId: 'request-1',
				chatId: 'chat-2',
				turnId: 'turn-1',
				status: 'accepted',
				acceptedAt: '2026-07-14T00:00:00.000Z',
				chat: forked,
			});

		await new ConversationSlashCommandService(deps).submitForkCommand(
			'chat-1',
			deps.sessions.byId['chat-1'],
			'continue here',
			images,
			true,
		);

		expect(deps.confirmHandoffFork).toHaveBeenCalledOnce();
		expect(mockForkRunChat).toHaveBeenCalledTimes(2);
		const first = mockForkRunChat.mock.calls[0]![0];
		const confirmed = mockForkRunChat.mock.calls[1]![0];
		expect(first.expectedSource).toMatchObject({ transcriptViewId: 'view-1', model: 'sonnet' });
		expect(first.images).toHaveLength(1);
		expect(first).not.toHaveProperty('allowHandoffFork');
		expect(confirmed).toEqual({ ...first, allowHandoffFork: true });
		expect(confirmed).toMatchObject({
			clientRequestId: first.clientRequestId,
			clientMessageId: first.clientMessageId,
			chatId: first.chatId,
		});
		expect(deps.navigation.openForkedChat).toHaveBeenCalledWith('chat-2', 'chat-1');
		expect(deps.beginTurn).toHaveBeenCalledWith('chat-2');
	});

	it('retries an ambiguous fork response with the same command identity', async () => {
		const { deps } = createDeps();
		const forked = createServerEntry('chat-2');
		mockForkRunChat
			.mockRejectedValueOnce(new TypeError('connection closed'))
			.mockResolvedValueOnce({
				success: true,
				commandType: 'fork-run',
				clientRequestId: 'request-1',
				chatId: 'chat-2',
				turnId: 'turn-1',
				status: 'duplicate',
				acceptedAt: '2026-07-14T00:00:00.000Z',
				chat: forked,
			});

		await new ConversationSlashCommandService(deps).submitForkCommand(
			'chat-1',
			deps.sessions.byId['chat-1'],
			'continue here',
			[],
			true,
		);

		expect(mockForkRunChat).toHaveBeenCalledTimes(2);
		expect(mockForkRunChat.mock.calls[1][0]).toEqual(mockForkRunChat.mock.calls[0][0]);
		expect(deps.navigation.openForkedChat).toHaveBeenCalledWith('chat-2', 'chat-1');
	});

	it('does not restore a fork prompt after two ambiguous outcomes', async () => {
		const { deps, composerState, appendLocalNoticeForChat } = createDeps();
		mockForkRunChat.mockRejectedValue(new TypeError('connection closed'));

		await new ConversationSlashCommandService(deps).submitForkCommand(
			'chat-1',
			deps.sessions.byId['chat-1'],
			'continue here',
			[],
			true,
		);

		expect(mockForkRunChat).toHaveBeenCalledTimes(2);
		expect(mockForkRunChat.mock.calls[1][0]).toEqual(mockForkRunChat.mock.calls[0][0]);
		expect(composerState.inputText).toBe('');
		expect(composerState.restoreDraftIfRevision).not.toHaveBeenCalled();
		expect(appendLocalNoticeForChat).toHaveBeenCalledWith(
			'chat-1',
			'error',
			'Could not confirm whether the fork was created. Check the chat list before trying again.',
		);
	});

	it('does not restore a bare fork command after two lost replies', async () => {
		const { deps, composerState, appendLocalNoticeForChat } = createDeps();
		mockForkChat.mockRejectedValue(new TypeError('connection closed'));

		const outcome = await new ConversationSlashCommandService(deps).submitForkCommand(
			'chat-1',
			deps.sessions.byId['chat-1'],
			'',
			[],
			true,
		);

		expect(outcome).toBe('unknown');
		expect(mockForkChat).toHaveBeenCalledTimes(2);
		expect(mockForkChat.mock.calls[1][0]).toEqual(mockForkChat.mock.calls[0][0]);
		expect(composerState.restoreDraftIfRevision).not.toHaveBeenCalled();
		expect(appendLocalNoticeForChat).toHaveBeenCalledWith(
			'chat-1',
			'error',
			'Could not confirm whether the fork was created. Check the chat list before trying again.',
		);
	});

	it('clears the forking progress notice through its captured revision on success', async () => {
		const { deps, appendLocalNoticeForChat, noticeRevisionForChat, clearLocalNoticesForChat } =
			createDeps();
		mockForkRunChat.mockResolvedValueOnce({
			success: true,
			commandType: 'fork-run',
			clientRequestId: 'request-1',
			chatId: 'chat-2',
			turnId: 'turn-1',
			status: 'accepted',
			acceptedAt: '2026-07-14T00:00:00.000Z',
			chat: createServerEntry('chat-2'),
		});

		await new ConversationSlashCommandService(deps).submitForkCommand(
			'chat-1',
			deps.sessions.byId['chat-1'],
			'continue here',
			[],
			true,
		);

		expect(appendLocalNoticeForChat).toHaveBeenCalledWith('chat-1', 'progress', 'Forking chat...');
		expect(noticeRevisionForChat).toHaveBeenCalledWith('chat-1');
		expect(clearLocalNoticesForChat).toHaveBeenCalledWith('chat-1', 1);
	});

	it('keeps the failure notice appended after the forking progress notice', async () => {
		const { deps, appendLocalNoticeForChat, clearLocalNoticesForChat } = createDeps();
		mockForkRunChat.mockRejectedValueOnce(
			new ApiError(409, 'Chat is running', 'CHAT_RUNNING', undefined, true),
		);

		const outcome = await new ConversationSlashCommandService(deps).submitForkCommand(
			'chat-1',
			deps.sessions.byId['chat-1'],
			'continue here',
			[],
			true,
		);

		expect(outcome).toBe('rejected');
		expect(appendLocalNoticeForChat).toHaveBeenCalledTimes(2);
		expect(appendLocalNoticeForChat).toHaveBeenLastCalledWith(
			'chat-1',
			'error',
			'Failed to fork chat: Chat is running',
		);
		expect(clearLocalNoticesForChat).toHaveBeenCalledWith('chat-1', 1);
	});

	it('clears the forking progress notice when the handoff fork confirmation is declined', async () => {
		const { deps, appendLocalNoticeForChat, clearLocalNoticesForChat } = createDeps();
		mockForkRunChat.mockRejectedValueOnce(
			new ApiError(
				409,
				'The transcript is not written yet',
				'TRANSCRIPT_NOT_YET_PERSISTED',
				undefined,
				true,
			),
		);
		deps.confirmHandoffFork.mockResolvedValueOnce(false);

		const outcome = await new ConversationSlashCommandService(deps).submitForkCommand(
			'chat-1',
			deps.sessions.byId['chat-1'],
			'continue here',
			[],
			true,
		);

		expect(outcome).toBe('rejected');
		expect(appendLocalNoticeForChat).toHaveBeenCalledTimes(1);
		expect(clearLocalNoticesForChat).toHaveBeenCalledWith('chat-1', 1);
	});

	it('clears the forking progress notice after a bare fork settles', async () => {
		const { deps, clearLocalNoticesForChat } = createDeps();
		mockForkChat.mockResolvedValueOnce({ success: true, chat: createServerEntry('chat-2') });

		const outcome = await new ConversationSlashCommandService(deps).submitForkCommand(
			'chat-1',
			deps.sessions.byId['chat-1'],
			'',
			[],
			true,
		);

		expect(outcome).toBe('accepted');
		expect(mockForkChat).toHaveBeenCalledWith({
			sourceChatId: 'chat-1',
			chatId: expect.stringMatching(/^\d+$/),
			clientRequestId: expect.any(String),
		});
		expect(clearLocalNoticesForChat).toHaveBeenCalledWith('chat-1', 1);
	});

	it('clears the handoff progress notice through its captured revision on success', async () => {
		const { deps, appendLocalNoticeForChat, clearLocalNoticesForChat } = createDeps();
		mockSelfHandoffRunChat.mockResolvedValueOnce({
			success: true,
			commandType: 'fork-run',
			clientRequestId: 'request-1',
			chatId: 'chat-2',
			turnId: 'turn-1',
			status: 'accepted',
			acceptedAt: '2026-07-14T00:00:00.000Z',
			chat: createServerEntry('chat-2'),
		});

		await new ConversationSlashCommandService(deps).submitHandoffCommand(
			'chat-1',
			deps.sessions.byId['chat-1'],
			'take over here',
			[],
			true,
		);

		expect(appendLocalNoticeForChat).toHaveBeenCalledWith(
			'chat-1',
			'progress',
			'Continuing in a new chat...',
		);
		expect(clearLocalNoticesForChat).toHaveBeenCalledWith('chat-1', 1);
		expect(deps.navigation.navigateToChat).toHaveBeenCalledWith('chat-2');
	});

	it('keeps the handoff failure notice appended after the progress notice', async () => {
		const { deps, appendLocalNoticeForChat, clearLocalNoticesForChat } = createDeps();
		mockSelfHandoffRunChat.mockRejectedValueOnce(
			new ApiError(409, 'Chat is running', 'CHAT_RUNNING', undefined, true),
		);

		const outcome = await new ConversationSlashCommandService(deps).submitHandoffCommand(
			'chat-1',
			deps.sessions.byId['chat-1'],
			'take over here',
			[],
			true,
		);

		expect(outcome).toBe('rejected');
		expect(appendLocalNoticeForChat).toHaveBeenLastCalledWith(
			'chat-1',
			'error',
			'Failed to hand off chat: Chat is running',
		);
		expect(clearLocalNoticesForChat).toHaveBeenCalledWith('chat-1', 1);
	});

	it('forks without a message and preserves the requested ordinal', async () => {
		const { deps } = createDeps();
		const forked = createServerEntry('chat-2');
		mockForkChat.mockResolvedValueOnce({ success: true, chat: forked });

		await new ConversationSlashCommandService(deps).forkChat('chat-1', 9);

		expect(mockForkChat).toHaveBeenCalledWith({
			sourceChatId: 'chat-1',
			chatId: expect.stringMatching(/^\d+$/),
			upToOrdinal: 9,
			transcriptViewId: 'view-1',
			clientRequestId: expect.any(String),
		});
		expect(deps.sessions.upsertServerChat).toHaveBeenCalledWith(forked);
		expect(deps.navigation.openForkedChat).toHaveBeenCalledWith('chat-2', 'chat-1');
		expect(deps.navigation.navigateToChat).not.toHaveBeenCalled();
		expect(deps.sessions.setSelectedChatId).not.toHaveBeenCalled();
	});

	it.each([true, false])('settles pending settings before a point fork: %s', async (accepted) => {
		const { deps, appendLocalNoticeForChat, clearLocalNoticesForChat } = createDeps();
		const gate = Promise.withResolvers<boolean>();
		deps.pendingSettings.mockReturnValue(gate.promise);
		if (accepted)
			mockForkChat.mockResolvedValueOnce({ success: true, chat: createServerEntry('chat-2') });
		const pending = new ConversationSlashCommandService(deps).forkChat('chat-1', 9);
		expect(mockForkChat).not.toHaveBeenCalled();
		expect(clearLocalNoticesForChat).not.toHaveBeenCalled();
		gate.resolve(accepted);
		await pending;
		expect(mockForkChat).toHaveBeenCalledTimes(accepted ? 1 : 0);
		expect(appendLocalNoticeForChat).toHaveBeenCalledExactlyOnceWith(
			'chat-1',
			'progress',
			'Forking chat...',
		);
		expect(clearLocalNoticesForChat).toHaveBeenCalledWith('chat-1', 1);
	});

	it('shows fork progress on the source chat until the fork settles', async () => {
		const { deps, appendLocalNoticeForChat, clearLocalNoticesForChat } = createDeps();
		let resolveFork!: (value: {
			success: true;
			chat: ReturnType<typeof createServerEntry>;
		}) => void;
		mockForkChat.mockReturnValueOnce(
			new Promise((resolve) => {
				resolveFork = resolve;
			}),
		);

		const forking = new ConversationSlashCommandService(deps).forkChat('chat-1', 9);
		await Promise.resolve();

		expect(appendLocalNoticeForChat).toHaveBeenCalledExactlyOnceWith(
			'chat-1',
			'progress',
			'Forking chat...',
		);
		expect(clearLocalNoticesForChat).not.toHaveBeenCalled();
		resolveFork({ success: true, chat: createServerEntry('chat-2') });
		await forking;
		expect(clearLocalNoticesForChat).toHaveBeenCalledWith('chat-1', 1);
	});

	it('forks from the explicitly supplied panel transcript', async () => {
		const { deps } = createDeps();
		const forked = createServerEntry('chat-2');
		mockForkChat.mockResolvedValueOnce({ success: true, chat: forked });
		const panelTranscript = {
			entries: [
				{
					ordinal: 4,
					message: new AssistantMessage('2026-07-29T00:00:00.000Z', 'panel reply'),
				},
			],
			getCursor: () => ({ transcriptViewId: 'view-panel', lastOrdinal: 4 }),
		};

		await new ConversationSlashCommandService(deps).forkChat('chat-1', 4, {
			transcript: panelTranscript,
		});

		expect(mockForkChat).toHaveBeenCalledWith({
			sourceChatId: 'chat-1',
			chatId: expect.stringMatching(/^\d+$/),
			upToOrdinal: 4,
			transcriptViewId: 'view-panel',
			clientRequestId: expect.any(String),
		});
	});

	it('refetches, remaps, and retries a stale fork point once', async () => {
		const { deps, cursor, appendLocalNoticeForChat } = createDeps();
		deps.chatState.entries = [
			{
				ordinal: 9,
				message: new UserMessage('2026-07-29T00:00:00.000Z', 'prompt', undefined, {
					clientMessageId: 'message-1',
				}),
			},
		];
		const forked = createServerEntry('chat-2');
		mockForkChat
			.mockRejectedValueOnce(
				new ApiError(409, 'The view changed', 'STALE_TRANSCRIPT_VIEW', undefined, true),
			)
			.mockResolvedValueOnce({ success: true, chat: forked });
		deps.refetchTranscript.mockImplementationOnce(async () => {
			cursor.transcriptViewId = 'view-2';
			cursor.lastOrdinal = 12;
			deps.chatState.entries = [
				{
					ordinal: 12,
					message: new UserMessage('2026-07-29T01:00:00.000Z', 'prompt', undefined, {
						clientMessageId: 'message-1',
					}),
				},
			];
		});

		await new ConversationSlashCommandService(deps).forkChat('chat-1', 9);

		expect(mockForkChat).toHaveBeenCalledTimes(2);
		expect(mockForkChat.mock.calls[0]?.[0]).toMatchObject({
			upToOrdinal: 9,
			transcriptViewId: 'view-1',
		});
		expect(mockForkChat.mock.calls[1]?.[0]).toMatchObject({
			chatId: mockForkChat.mock.calls[0]?.[0].chatId,
			upToOrdinal: 12,
			transcriptViewId: 'view-2',
		});
		expect(mockForkChat.mock.calls[1]?.[0].clientRequestId).not.toBe(
			mockForkChat.mock.calls[0]?.[0].clientRequestId,
		);
		expect(deps.refetchTranscript).toHaveBeenCalledWith('chat-1');
		expect(appendLocalNoticeForChat).toHaveBeenCalledExactlyOnceWith(
			'chat-1',
			'progress',
			'Forking chat...',
		);
		expect(deps.navigation.openForkedChat).toHaveBeenCalledWith('chat-2', 'chat-1');
	});

	it('does not retry a stale selection against a shifted duplicate window', async () => {
		const { deps, cursor, appendLocalNoticeForChat } = createDeps();
		const duplicate = new AssistantMessage('2026-07-29T00:00:00.000Z', 'same reply');
		deps.chatState.entries = [
			{ ordinal: 8, message: duplicate },
			{ ordinal: 9, message: duplicate },
		];
		mockForkChat.mockRejectedValueOnce(
			new ApiError(409, 'The view changed', 'STALE_TRANSCRIPT_VIEW', undefined, true),
		);
		deps.refetchTranscript.mockImplementationOnce(async () => {
			cursor.transcriptViewId = 'view-2';
			deps.chatState.entries = [
				{ ordinal: 11, message: duplicate },
				{ ordinal: 12, message: duplicate },
			];
		});

		await new ConversationSlashCommandService(deps).forkChat('chat-1', 9);

		expect(mockForkChat).toHaveBeenCalledTimes(1);
		expect(deps.refetchTranscript).toHaveBeenCalledWith('chat-1');
		expect(appendLocalNoticeForChat).toHaveBeenCalledWith(
			'chat-1',
			'error',
			'Failed to fork chat: The view changed',
		);
		expect(deps.sessions.setSelectedChatId).not.toHaveBeenCalled();
	});

	it('preserves the stale fork error when the view refetch fails', async () => {
		const { deps, appendLocalNoticeForChat } = createDeps();
		mockForkChat.mockRejectedValueOnce(
			new ApiError(409, 'The original stale view', 'STALE_TRANSCRIPT_VIEW', undefined, true),
		);
		deps.refetchTranscript.mockRejectedValueOnce(
			new ApiError(409, 'Chat is running', 'CHAT_RUNNING', undefined, true),
		);

		await new ConversationSlashCommandService(deps).forkChat('chat-1', 9);

		expect(mockForkChat).toHaveBeenCalledTimes(1);
		expect(deps.refetchTranscript).toHaveBeenCalledWith('chat-1');
		expect(appendLocalNoticeForChat).toHaveBeenCalledWith(
			'chat-1',
			'error',
			'Failed to fork chat: The original stale view',
		);
	});

	it('asks before forking a point the provider has not persisted, then repeats it with consent', async () => {
		const { deps, appendLocalNoticeForChat } = createDeps();
		const forked = createServerEntry('chat-2');
		mockForkChat
			.mockRejectedValueOnce(
				new ApiError(
					409,
					'The transcript is not written yet',
					'TRANSCRIPT_NOT_YET_PERSISTED',
					undefined,
					true,
				),
			)
			.mockResolvedValueOnce({ success: true, chat: forked });

		await new ConversationSlashCommandService(deps).forkChat('chat-1', 9);

		expect(deps.confirmHandoffFork).toHaveBeenCalledExactlyOnceWith(
			'The transcript is not written yet',
		);
		expect(mockForkChat).toHaveBeenCalledTimes(2);
		expect(mockForkChat.mock.calls[0]?.[0]).not.toHaveProperty('allowHandoffFork');
		expect(mockForkChat.mock.calls[1]?.[0]).toMatchObject({
			chatId: mockForkChat.mock.calls[0]?.[0].chatId,
			clientRequestId: mockForkChat.mock.calls[0]?.[0].clientRequestId,
			upToOrdinal: 9,
			allowHandoffFork: true,
		});
		expect(appendLocalNoticeForChat).toHaveBeenCalledExactlyOnceWith(
			'chat-1',
			'progress',
			'Forking chat...',
		);
		expect(deps.navigation.openForkedChat).toHaveBeenCalledWith('chat-2', 'chat-1');
	});

	it('leaves the chat untouched when the handoff fork is declined', async () => {
		const { deps, appendLocalNoticeForChat } = createDeps();
		deps.confirmHandoffFork.mockResolvedValueOnce(false);
		mockForkChat.mockRejectedValueOnce(
			new ApiError(
				409,
				'The transcript is not written yet',
				'TRANSCRIPT_NOT_YET_PERSISTED',
				undefined,
				true,
			),
		);

		await new ConversationSlashCommandService(deps).forkChat('chat-1', 9);

		expect(mockForkChat).toHaveBeenCalledTimes(1);
		expect(appendLocalNoticeForChat).toHaveBeenCalledExactlyOnceWith(
			'chat-1',
			'progress',
			'Forking chat...',
		);
		expect(deps.sessions.setSelectedChatId).not.toHaveBeenCalled();
	});
});

type CommandBehaviorName =
	| 'rename'
	| 'move'
	| 'tag'
	| 'in'
	| 'steer'
	| 'fork'
	| 'handoff'
	| 'compact';

interface CommandBehaviorCase {
	name: string;
	command: CommandBehaviorName;
	text: string;
	status?: ChatSessionRecord['status'];
	isProcessing?: boolean;
	executionPolicy?: 'conversation' | 'literal';
	attachments?: boolean;
	supportsFork?: boolean;
	supportsForkWhileRunning?: boolean;
	supportsSteering?: boolean;
	result?: 'failure' | 'unknown';
	editWhileRunning?: boolean;
	switchWhileRunning?: boolean;
	api?: boolean;
	attempts?: number;
	clear?: boolean;
	restore?: 'restored' | 'blocked';
	scroll?: boolean;
	notice?: string | RegExp;
	expected:
		| { kind: 'continue'; content: string }
		| { kind: 'steer'; content: string }
		| { kind: 'handled'; outcome: 'accepted' | 'rejected' | 'unknown' | 'no-op' };
}

const commandBehaviorCases: readonly CommandBehaviorCase[] = [
	{ name: 'literal compact passes through', command: 'compact', text: '/compact', executionPolicy: 'literal', attachments: false, expected: { kind: 'continue', content: '/compact' } },
	{ name: 'literal compact passes through with files', command: 'compact', text: '/compact', executionPolicy: 'literal', attachments: true, expected: { kind: 'continue', content: '/compact' } },
	{ name: 'literal steer passes through', command: 'steer', text: '/steer Continue', executionPolicy: 'literal', attachments: false, expected: { kind: 'continue', content: '/steer Continue' } },
	{ name: 'literal handoff passes through', command: 'handoff', text: '/handoff Continue', executionPolicy: 'literal', attachments: false, expected: { kind: 'continue', content: '/handoff Continue' } },
	{ name: 'literal fork passes through', command: 'fork', text: '/fork text', executionPolicy: 'literal', attachments: false, expected: { kind: 'continue', content: '/fork text' } },
	{ name: 'literal schedule preserves spacing', command: 'in', executionPolicy: 'literal', text: '/in 1m   Continue  ', api: true, clear: true, scroll: true, notice: /Prompt scheduled for .+\./, expected: { kind: 'handled', outcome: 'accepted' } },
	{ name: 'rename success', command: 'rename', text: '/rename Synthetic title', api: true, clear: true, expected: { kind: 'handled', outcome: 'accepted' } },
	{ name: 'rename title required', command: 'rename', text: '/rename', notice: 'Enter a title after /rename.', expected: { kind: 'handled', outcome: 'rejected' } },
	{ name: 'rename draft', command: 'rename', text: '/rename Synthetic title', status: 'draft', notice: 'Start this chat before renaming it.', expected: { kind: 'handled', outcome: 'rejected' } },
	{ name: 'rename draft takes precedence', command: 'rename', text: '/rename Synthetic title', status: 'draft', attachments: true, notice: 'Start this chat before renaming it.', expected: { kind: 'handled', outcome: 'rejected' } },
	{ name: 'rename attachments', command: 'rename', text: '/rename Synthetic title', attachments: true, notice: 'Rename commands are text-only. Remove the attachments and try again.', expected: { kind: 'handled', outcome: 'rejected' } },
	{ name: 'move success', command: 'move', text: '/move top', api: true, clear: true, scroll: true, notice: 'Moved this chat to the top of its section in Manual order.', expected: { kind: 'handled', outcome: 'accepted' } },
	{ name: 'move arguments', command: 'move', text: '/move later', notice: 'Use /move top or /move bottom.', expected: { kind: 'handled', outcome: 'rejected' } },
	{ name: 'move arguments take precedence', command: 'move', text: '/move later', status: 'draft', notice: 'Use /move top or /move bottom.', expected: { kind: 'handled', outcome: 'rejected' } },
	{ name: 'move draft', command: 'move', text: '/move top', status: 'draft', notice: 'Start this chat before changing its Manual order.', expected: { kind: 'handled', outcome: 'rejected' } },
	{ name: 'move attachments', command: 'move', text: '/move top', attachments: true, notice: 'Move commands are text-only. Remove the attachments and try again.', expected: { kind: 'handled', outcome: 'rejected' } },
	{ name: 'tag success', command: 'tag', text: '/tag add urgent', api: true, clear: true, scroll: true, notice: 'Added tags: urgent.', expected: { kind: 'handled', outcome: 'accepted' } },
	{ name: 'tag draft success', command: 'tag', text: '/tag add urgent', status: 'draft', api: true, clear: true, scroll: true, notice: 'Added tags: urgent.', expected: { kind: 'handled', outcome: 'accepted' } },
	{ name: 'tag arguments', command: 'tag', text: '/tag add', notice: 'Use /tag add <tag> [tag...] or /tag rm <tag> [tag...].', expected: { kind: 'handled', outcome: 'rejected' } },
	{ name: 'tag arguments take precedence', command: 'tag', text: '/tag add', attachments: true, notice: 'Use /tag add <tag> [tag...] or /tag rm <tag> [tag...].', expected: { kind: 'handled', outcome: 'rejected' } },
	{ name: 'tag attachments', command: 'tag', text: '/tag add urgent', attachments: true, notice: 'Tag commands are text-only. Remove the attachments and try again.', expected: { kind: 'handled', outcome: 'rejected' } },
	{ name: 'schedule success', command: 'in', text: '/in 1m Continue', api: true, clear: true, scroll: true, notice: /Prompt scheduled for .+\./, expected: { kind: 'handled', outcome: 'accepted' } },
	{ name: 'schedule duration required', command: 'in', text: '/in', notice: 'Enter a duration after /in.', expected: { kind: 'handled', outcome: 'rejected' } },
	{ name: 'schedule sub-minute', command: 'in', text: '/in 30s Continue', notice: 'Seconds and milliseconds are not supported. Use at least one minute.', expected: { kind: 'handled', outcome: 'rejected' } },
	{ name: 'schedule invalid format', command: 'in', text: '/in later Continue', notice: 'Use a duration such as 1m, 3h, or 1d4h15m. Order units as days, hours, then minutes.', expected: { kind: 'handled', outcome: 'rejected' } },
	{ name: 'schedule too short', command: 'in', text: '/in 0m Continue', notice: 'The duration must be at least one minute.', expected: { kind: 'handled', outcome: 'rejected' } },
	{ name: 'schedule too long', command: 'in', text: '/in 366d Continue', notice: 'The duration cannot exceed 365 days.', expected: { kind: 'handled', outcome: 'rejected' } },
	{ name: 'schedule prompt required', command: 'in', text: '/in 1m', notice: 'Enter the prompt to schedule after the duration.', expected: { kind: 'handled', outcome: 'rejected' } },
	{ name: 'schedule slash prompt', command: 'in', text: '/in 1m /compact', notice: 'Scheduled prompts cannot begin with a slash command.', expected: { kind: 'handled', outcome: 'rejected' } },
	{ name: 'schedule draft', command: 'in', text: '/in 1m Continue', status: 'draft', notice: 'Start this chat before scheduling a prompt.', expected: { kind: 'handled', outcome: 'rejected' } },
	{ name: 'schedule draft with attachments', command: 'in', text: '/in 1m Continue', status: 'draft', attachments: true, notice: 'Start this chat before scheduling a prompt.', expected: { kind: 'handled', outcome: 'rejected' } },
	{ name: 'schedule attachments', command: 'in', text: '/in 1m Continue', attachments: true, notice: 'Scheduled prompts are text-only. Remove the attachments and try again.', expected: { kind: 'handled', outcome: 'rejected' } },
	{ name: 'steer success', command: 'steer', text: '/steer Focus here', expected: { kind: 'steer', content: 'Focus here' } },
	{ name: 'steer prompt required', command: 'steer', text: '/steer', notice: 'Add guidance after /steer.', expected: { kind: 'handled', outcome: 'rejected' } },
	{ name: 'steer unsupported', command: 'steer', text: '/steer Focus here', supportsSteering: false, notice: '/steer is not supported by this agent.', expected: { kind: 'handled', outcome: 'rejected' } },
	{ name: 'steer attachments', command: 'steer', text: '/steer Focus here', attachments: true, notice: 'Remove attachments before steering the active turn.', expected: { kind: 'handled', outcome: 'rejected' } },
	{ name: 'fork success', command: 'fork', text: '/fork Continue', api: true, clear: true, expected: { kind: 'handled', outcome: 'accepted' } },
	{ name: 'fork with message and file', command: 'fork', text: '/fork Continue', attachments: true, api: true, clear: true, expected: { kind: 'handled', outcome: 'accepted' } },
	{ name: 'fork draft', command: 'fork', text: '/fork Continue', status: 'draft', notice: 'Cannot fork a draft chat. Select an existing chat first.', expected: { kind: 'handled', outcome: 'rejected' } },
	{ name: 'fork while running unsupported', command: 'fork', text: '/fork Continue', isProcessing: true, notice: 'Cannot fork while chat is processing', expected: { kind: 'handled', outcome: 'rejected' } },
	{ name: 'bare fork attachments', command: 'fork', text: '/fork', executionPolicy: 'conversation', attachments: true, notice: 'Fork without a message cannot include attachments. Remove the attachments and try again.', expected: { kind: 'handled', outcome: 'rejected' } },
	{ name: 'bare fork attachments while running', command: 'fork', text: '/fork', executionPolicy: 'conversation', attachments: true, isProcessing: true, notice: 'Fork without a message cannot include attachments. Remove the attachments and try again.', expected: { kind: 'handled', outcome: 'rejected' } },
	{ name: 'literal bare fork attachments', command: 'fork', text: '/fork', executionPolicy: 'literal', attachments: true, notice: 'Fork without a message cannot include attachments. Remove the attachments and try again.', expected: { kind: 'handled', outcome: 'rejected' } },
	{ name: 'literal bare fork attachments take precedence', command: 'fork', text: '/fork', executionPolicy: 'literal', attachments: true, isProcessing: true, notice: 'Fork without a message cannot include attachments. Remove the attachments and try again.', expected: { kind: 'handled', outcome: 'rejected' } },
	{ name: 'unsupported fork continues', command: 'fork', text: '/fork Continue', supportsFork: false, expected: { kind: 'continue', content: '/fork Continue' } },
	{ name: 'handoff success', command: 'handoff', text: '/handoff Continue', api: true, clear: true, expected: { kind: 'handled', outcome: 'accepted' } },
	{ name: 'handoff draft', command: 'handoff', text: '/handoff Continue', status: 'draft', notice: 'Start the chat before handing it off.', expected: { kind: 'handled', outcome: 'rejected' } },
	{ name: 'handoff message required', command: 'handoff', text: '/handoff', notice: '/handoff needs a message for the new chat.', expected: { kind: 'handled', outcome: 'rejected' } },
	{ name: 'compact success', command: 'compact', text: '/compact keep decisions', api: true, clear: true, expected: { kind: 'handled', outcome: 'accepted' } },
	{ name: 'compact attachments', command: 'compact', text: '/compact', executionPolicy: 'conversation', attachments: true, notice: 'Compact commands are text-only. Remove the attachments and try again.', expected: { kind: 'handled', outcome: 'rejected' } },
	{ name: 'compact attachments while running', command: 'compact', text: '/compact', executionPolicy: 'conversation', attachments: true, isProcessing: true, notice: 'Compact commands are text-only. Remove the attachments and try again.', expected: { kind: 'handled', outcome: 'rejected' } },
	{ name: 'compact draft', command: 'compact', text: '/compact', status: 'draft', notice: 'Cannot compact a draft chat. Send a message first.', expected: { kind: 'handled', outcome: 'rejected' } },
	{ name: 'rename failure restores', command: 'rename', text: '/rename Synthetic title', result: 'failure', api: true, clear: true, restore: 'restored', expected: { kind: 'handled', outcome: 'rejected' } },
	{ name: 'move failure restores', command: 'move', text: '/move top', result: 'failure', api: true, clear: true, restore: 'restored', expected: { kind: 'handled', outcome: 'rejected' } },
	{ name: 'tag failure restores and notifies', command: 'tag', text: '/tag add urgent', result: 'failure', api: true, clear: true, restore: 'restored', notice: 'Failed to update chat tags.', expected: { kind: 'handled', outcome: 'rejected' } },
	{ name: 'schedule failure restores and notifies', command: 'in', text: '/in 1m Continue', result: 'failure', api: true, clear: true, restore: 'restored', notice: 'Failed to schedule prompt: save failed', expected: { kind: 'handled', outcome: 'rejected' } },
	{ name: 'fork failure restores and notifies', command: 'fork', text: '/fork Continue', result: 'failure', api: true, clear: true, restore: 'restored', notice: 'Failed to fork chat: save failed', expected: { kind: 'handled', outcome: 'rejected' } },
	{ name: 'handoff failure restores and notifies', command: 'handoff', text: '/handoff Continue', result: 'failure', api: true, clear: true, restore: 'restored', notice: 'Failed to hand off chat: save failed', expected: { kind: 'handled', outcome: 'rejected' } },
	{ name: 'compact failure restores and notifies', command: 'compact', text: '/compact keep decisions', result: 'failure', api: true, clear: true, restore: 'restored', notice: 'Failed to compact: save failed', expected: { kind: 'handled', outcome: 'rejected' } },
	{ name: 'tag unknown outcome', command: 'tag', text: '/tag add urgent', result: 'unknown', api: true, clear: true, restore: 'restored', notice: 'Garcon could not confirm whether the tag change was saved. Confirm the saved tags before editing again.', expected: { kind: 'handled', outcome: 'rejected' } },
	{ name: 'schedule unknown outcome', command: 'in', text: '/in 1m Continue', result: 'unknown', api: true, clear: true, notice: 'Could not confirm whether this prompt was scheduled. It may still be saved. Check Scheduled prompts and its run log before submitting it again. Original command:\n/in 1m Continue', expected: { kind: 'handled', outcome: 'unknown' } },
	{ name: 'fork unknown outcome', command: 'fork', text: '/fork Continue', result: 'unknown', api: true, attempts: 2, clear: true, notice: 'Could not confirm whether the fork was created. Check the chat list before trying again.', expected: { kind: 'handled', outcome: 'unknown' } },
	{ name: 'handoff unknown outcome', command: 'handoff', text: '/handoff Continue', result: 'unknown', api: true, attempts: 2, clear: true, notice: 'The handoff may have started. Check your chat list before trying again.', expected: { kind: 'handled', outcome: 'unknown' } },
	{ name: 'move success after chat switch', command: 'move', text: '/move top', switchWhileRunning: true, api: true, clear: true, notice: 'Moved this chat to the top of its section in Manual order.', expected: { kind: 'handled', outcome: 'accepted' } },
	{ name: 'schedule failure after chat switch', command: 'in', text: '/in 1m Continue', result: 'failure', switchWhileRunning: true, api: true, clear: true, restore: 'restored', notice: 'Failed to schedule prompt: save failed', expected: { kind: 'handled', outcome: 'rejected' } },
	{ name: 'fork failure after chat switch', command: 'fork', text: '/fork Continue', result: 'failure', switchWhileRunning: true, api: true, clear: true, restore: 'restored', notice: 'Failed to fork chat: save failed', expected: { kind: 'handled', outcome: 'rejected' } },
	{ name: 'rename failure after draft edit', command: 'rename', text: '/rename Synthetic title', result: 'failure', editWhileRunning: true, api: true, clear: true, restore: 'blocked', expected: { kind: 'handled', outcome: 'rejected' } },
	{ name: 'schedule failure after draft edit', command: 'in', text: '/in 1m Continue', result: 'failure', editWhileRunning: true, api: true, clear: true, restore: 'blocked', notice: 'Failed to schedule prompt: save failed', expected: { kind: 'handled', outcome: 'rejected' } },
	{ name: 'compact failure after draft edit', command: 'compact', text: '/compact keep decisions', result: 'failure', editWhileRunning: true, api: true, clear: true, restore: 'blocked', notice: 'Failed to compact: save failed', expected: { kind: 'handled', outcome: 'rejected' } },
];

describe('slash command behavior table', () => {
	beforeEach(() => {
		vi.resetAllMocks();
	});

	it.each(commandBehaviorCases)('$name', async (testCase) => {
		const attachment = testCase.attachments
			? new File(['image'], 'capture.png', { type: 'image/png' })
			: null;
		const chat = createChat({
			status: testCase.status ?? 'running',
			isProcessing: testCase.isProcessing ?? false,
		});
		const { deps, composerState, noticesByChatId } = createDeps(chat);
		deps.modelCatalog.supportsFork.mockReturnValue(testCase.supportsFork ?? true);
		deps.modelCatalog.supportsForkWhileRunning.mockReturnValue(
			testCase.supportsForkWhileRunning ?? false,
		);
		deps.modelCatalog.supportsSteering.mockReturnValue(testCase.supportsSteering ?? true);
		composerState.inputText = testCase.text;
		const images = attachment ? [attachment] : [];
		composerState.images = images;
		let settle: (() => void) | undefined;

		if (testCase.api) {
			if (testCase.command === 'rename') {
				const pending = Promise.withResolvers<boolean>();
				deps.sessions.renameChat.mockReturnValue(pending.promise);
				settle = () => pending.resolve(testCase.result !== 'failure');
			} else if (testCase.command === 'move') {
				const pending = Promise.withResolvers<Awaited<ReturnType<typeof deps.moveChatToBoundary>>>();
				deps.moveChatToBoundary.mockReturnValue(pending.promise);
				settle = () => pending.resolve(testCase.result === 'failure' ? null : {
					success: true,
					chatId: chat.id,
					orderGroup: 'normal',
					changed: true,
				});
			} else if (testCase.command === 'tag') {
				const pending = Promise.withResolvers<Awaited<ReturnType<typeof deps.sessions.applyChatTagDelta>>>();
				deps.sessions.applyChatTagDelta.mockReturnValue(pending.promise);
				if (testCase.result === 'unknown') deps.sessions.tagReconciliationKind.mockReturnValue('durability');
				settle = () => {
					if (testCase.result === 'failure') pending.reject(new Error('save failed'));
					else if (testCase.result === 'unknown') pending.reject(new ApiError(503, 'Confirmation required', 'CHAT_TAG_SAVE_UNKNOWN'));
					else pending.resolve({
						success: true,
						chatId: chat.id,
						tags: ['urgent'],
						addedTags: ['urgent'],
						removedTags: [],
					});
				};
			} else if (testCase.command === 'in') {
				const pending = Promise.withResolvers<Awaited<ReturnType<typeof scheduleChatPrompt>>>();
				mockScheduleChatPrompt.mockReturnValue(pending.promise);
				settle = () => {
					if (testCase.result === 'failure') pending.reject(new Error('save failed'));
					else if (testCase.result === 'unknown') pending.reject(new ApiMutationOutcomeUnknownError('Unknown'));
					else pending.resolve({
						success: true,
						scheduledPrompt: {
							id: 'prompt-1',
							enabled: true,
							schedule: { type: 'once', nextRunAt: '2030-01-01T09:00:00.000Z' },
							target: { type: 'existing-chat', chatId: chat.id, busyBehavior: 'skip' },
							prompt: 'Continue',
							createdAt: '2029-01-01T00:00:00.000Z',
							updatedAt: '2029-01-01T00:00:00.000Z',
						},
						snapshot: { revision: 1, prompts: [], runLog: [] },
					});
				};
			} else if (testCase.command === 'fork') {
				const pending = Promise.withResolvers<Awaited<ReturnType<typeof forkRunChat>>>();
				mockForkRunChat.mockReturnValue(pending.promise);
				settle = () => {
					if (testCase.result === 'failure') pending.reject(new ApiError(400, 'save failed'));
					else if (testCase.result === 'unknown') pending.reject(new TypeError('connection closed'));
					else pending.resolve({
						success: true,
						commandType: 'fork-run',
						clientRequestId: 'request-fork',
						chatId: 'child-chat',
						turnId: 'turn-child',
						status: 'accepted',
						acceptedAt: '2026-08-10T00:00:00.000Z',
						chat: createServerEntry('child-chat'),
					});
				};
			} else if (testCase.command === 'handoff') {
				const pending = Promise.withResolvers<Awaited<ReturnType<typeof selfHandoffRunChat>>>();
				mockSelfHandoffRunChat.mockReturnValue(pending.promise);
				settle = () => {
					if (testCase.result === 'failure') pending.reject(new ApiError(400, 'save failed'));
					else if (testCase.result === 'unknown') pending.reject(new TypeError('connection closed'));
					else pending.resolve({
						success: true,
						commandType: 'self-handoff',
						clientRequestId: 'request-handoff',
						chatId: 'child-chat',
						turnId: 'turn-child',
						status: 'accepted',
						acceptedAt: '2026-08-10T00:00:00.000Z',
						chat: createServerEntry('child-chat'),
					});
				};
			} else if (testCase.command === 'compact') {
				const pending = Promise.withResolvers<Awaited<ReturnType<typeof compactChat>>>();
				mockCompactChat.mockReturnValue(pending.promise);
				settle = () => {
					if (testCase.result === 'failure') pending.reject(new Error('save failed'));
					else pending.resolve({
						success: true,
						commandType: 'compact',
						clientRequestId: 'request-compact',
						chatId: chat.id,
						status: 'accepted',
						acceptedAt: '2026-08-10T00:00:00.000Z',
					});
				};
			}
		}

		const dispatch = new ConversationSlashCommandService(deps).dispatchSubmission({
			chatId: chat.id,
			chat,
			text: testCase.text,
			images,
			ownsComposer: true,
			executionPolicy: testCase.executionPolicy ?? 'conversation',
		});
		if (testCase.editWhileRunning) composerState.inputText = 'edited draft';
		if (testCase.switchWhileRunning) {
			deps.sessions.selectedChatId = 'chat-2';
			deps.chatState.activeChatId = 'chat-2';
		}
		settle?.();

		if (testCase.expected.kind === 'continue' || testCase.expected.kind === 'steer') {
			expect(dispatch).toEqual(testCase.expected);
			return;
		}
		if (dispatch.kind !== 'handled') throw new Error('Expected a handled command');
		await expect(Promise.resolve(dispatch.outcome)).resolves.toBe(testCase.expected.outcome);
		expect(composerState.clearAfterSubmit).toHaveBeenCalledTimes(testCase.clear ? 1 : 0);
		if (testCase.restore === 'restored') {
			expect(composerState.restoreDraftIfRevision).toHaveReturnedWith(true);
			expect(composerState.inputText).toBe(testCase.text);
		} else if (testCase.restore === 'blocked') {
			expect(composerState.restoreDraftIfRevision).toHaveReturnedWith(false);
			expect(composerState.inputText).toBe('edited draft');
		} else {
			expect(composerState.restoreDraftIfRevision).not.toHaveBeenCalled();
			expect(composerState.inputText).toBe(testCase.clear ? '' : testCase.text);
			if (!testCase.clear) {
				expect(composerState.images).toHaveLength(attachment ? 1 : 0);
				if (attachment) expect(composerState.images[0]).toBe(attachment);
			}
		}
		if (testCase.notice) {
			const content = noticesByChatId[chat.id]?.at(-1)?.content;
			if (typeof testCase.notice === 'string') expect(content).toBe(testCase.notice);
			else expect(content).toMatch(testCase.notice);
		}
		if (testCase.switchWhileRunning) expect(noticesByChatId['chat-2']).toBeUndefined();
		expect(deps.scrollToBottom).toHaveBeenCalledTimes(testCase.scroll ? 1 : 0);
		if (testCase.command === 'in' && testCase.executionPolicy === 'literal') {
			expect(mockScheduleChatPrompt).toHaveBeenCalledWith(expect.objectContaining({ prompt: '  Continue  ' }));
		}
		if (testCase.api) {
			const attempts = testCase.attempts ?? 1;
			if (testCase.command === 'rename') expect(deps.sessions.renameChat).toHaveBeenCalledTimes(attempts);
			if (testCase.command === 'move') expect(deps.moveChatToBoundary).toHaveBeenCalledTimes(attempts);
			if (testCase.command === 'tag') expect(deps.sessions.applyChatTagDelta).toHaveBeenCalledTimes(attempts);
			if (testCase.command === 'in') expect(mockScheduleChatPrompt).toHaveBeenCalledTimes(attempts);
			if (testCase.command === 'fork') {
				expect(mockForkRunChat).toHaveBeenCalledTimes(attempts);
				if (attachment) expect(mockForkRunChat.mock.calls[0][0].images).toHaveLength(1);
			}
			if (testCase.command === 'handoff') expect(mockSelfHandoffRunChat).toHaveBeenCalledTimes(attempts);
			if (testCase.command === 'compact') expect(mockCompactChat).toHaveBeenCalledTimes(attempts);
		} else {
			expect(mockCompactChat).not.toHaveBeenCalled();
			expect(mockForkChat).not.toHaveBeenCalled();
			expect(mockForkRunChat).not.toHaveBeenCalled();
			expect(mockSelfHandoffRunChat).not.toHaveBeenCalled();
			expect(mockScheduleChatPrompt).not.toHaveBeenCalled();
		}
	});
});
