import { OverlayBackedTranscript, seedTranscript } from '$lib/chat/transcript/__tests__/transcript-fixture.js';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
	ActiveTranscriptState,
	INITIAL_VISIBLE_MESSAGES,
} from '../active-transcript-state.svelte.js';
import { ACTIVE_TRANSCRIPT_RETENTION_LIMIT } from '../transcript-page-progress.js';
import { ChatTranscriptCache } from '../chat-transcript-cache.svelte';
import {
	AgentSwitchMessage,
	AssistantMessage,
	BashToolUseMessage,
	CodexSubagentToolUseMessage,
	GarconScriptToolUseMessage,
	ToolResultMessage,
	TranscriptNoticeMessage,
	UserMessage,
	type ChatMessage,
} from '$shared/chat-types';
import type { ResendCandidate, TranscriptMessage } from '$shared/chat-view';
import { getChatMessages, getCombinedChatMessages } from '$lib/api/chats.js';
import { ApiError } from '$lib/api/client.js';
import type { ChatDisplayRow } from '../active-transcript-state.svelte.js';
import type { OptimisticUserInput } from '../optimistic-user-input.js';
import { mergeRowsWithOptimisticInputs } from '../transcript-row-projection.js';
import { ConversationTranscriptOverlayStore } from '../conversation-transcript-overlay-store.svelte.js';
import { afterMicrotasks } from './snapshot-test-helpers.js';

vi.mock('$lib/api/chats.js', () => ({
	getChatMessages: vi.fn(),
	getCombinedChatMessages: vi.fn(),
}));

const TS = '2026-06-01T00:00:00.000Z';

it('merges optimistic input ahead of a durable tail larger than the engine argument limit', () => {
	const rows = Array.from({ length: 150_000 }, (_, i) => ({
		kind: 'message' as const, id: `view:${i + 1}`, ordinal: i + 1, message: assistant('synthetic'),
	}));
	const optimistic = optimisticInput();
	const merged = mergeRowsWithOptimisticInputs(rows, [optimistic], new Map());
	expect(merged).toHaveLength(rows.length + 1);
	expect(merged[0].id).toBe(`optimistic:${optimistic.clientMessageId}`);
	expect(merged.slice(1)).toEqual(rows);
});

function entry(ordinal: number, message: ChatMessage): TranscriptMessage {
	return { ordinal, message };
}

function applyMessages(
	chat: ActiveTranscriptState,
	chatId: string,
	transcriptViewId: string,
	messages: TranscriptMessage[],
	firstOrdinal = messages[0]?.ordinal ?? 1,
	lastOrdinal = messages.at(-1)?.ordinal ?? firstOrdinal - 1,
) {
	return chat.applyMessages(chatId, transcriptViewId, messages, firstOrdinal, lastOrdinal);
}

function user(content: string, metadata: Record<string, unknown> = {}) {
	return new UserMessage(TS, content, undefined, metadata);
}

function assistant(content: string) {
	return new AssistantMessage(TS, content);
}

function assistantEntries(
	firstOrdinal: number,
	lastOrdinal: number,
	content: (ordinal: number) => string = (ordinal) => `message-${ordinal}`,
): TranscriptMessage[] {
	return Array.from({ length: lastOrdinal - firstOrdinal + 1 }, (_, index) => {
		const ordinal = firstOrdinal + index;
		return entry(ordinal, assistant(content(ordinal)));
	});
}

function contentOf(message: ChatMessage): string {
	return 'content' in message ? String(message.content) : '';
}

function rowContentOf(row: ChatDisplayRow): string {
	return row.kind === 'local-notice' ? row.content : contentOf(row.message);
}

function page(
	overrides: Partial<{
		transcriptViewId: string;
		messages: TranscriptMessage[];
		lastOrdinal: number;
		pageOldestOrdinal: number;
		pageNewestOrdinal: number;
		nextBeforeOrdinal: number | null;
		hasMore: boolean;
		resendCandidates: ResendCandidate[];
	}> = {},
) {
	const messages = overrides.messages ?? [entry(1, assistant('hello'))];
	const pageOldestOrdinal = overrides.pageOldestOrdinal ?? messages[0]?.ordinal ?? 0;
	const hasMore = overrides.hasMore ?? false;
	return {
		historyState: { kind: 'complete' as const },
		transcriptViewId: overrides.transcriptViewId ?? 'generation-1',
		messages,
		lastOrdinal: overrides.lastOrdinal ?? messages.at(-1)?.ordinal ?? 0,
		pageOldestOrdinal,
		pageNewestOrdinal: overrides.pageNewestOrdinal ?? messages.at(-1)?.ordinal
			?? overrides.lastOrdinal
			?? 0,
		nextBeforeOrdinal: overrides.nextBeforeOrdinal ?? (hasMore && pageOldestOrdinal > 1
			? pageOldestOrdinal
			: null),
		hasMore,
		resendCandidates: overrides.resendCandidates ?? [],
	};
}

function optimisticInput(overrides: Partial<OptimisticUserInput> = {}): OptimisticUserInput {
	return {
		chatId: 'chat-1',
		clientMessageId: 'msg-1',
		content: 'optimistic',
		createdAt: TS,
		delivery: 'pending',
		...overrides,
	};
}

describe('ActiveTranscriptState', () => {
	beforeEach(() => {
		localStorage.clear();
		vi.mocked(getChatMessages).mockReset();
		vi.mocked(getCombinedChatMessages).mockReset();
	});

	afterEach(() => vi.restoreAllMocks());

	it.each([{ target: 'initial' }, { target: 'row' }] as const)('retires echoes during $target navigation before returning to an echo-less latest page', async ({ target }) => {
		const cache = new ChatTranscriptCache({ limit: 100 });
		const overlays = new ConversationTranscriptOverlayStore();
		const chat = new ActiveTranscriptState(cache, overlays.forChat('chat-1'), {
			onRecoveredMessages: (chatId, messages) => { overlays.clearEchoedInputs(chatId, messages); },
		});
		const latest = assistantEntries(951, 1000);
		seedTranscript(chat, 'chat-1', 'generation-1', latest, {
			lastOrdinal: 1000, pageOldestOrdinal: 951, nextBeforeOrdinal: 951, hasMore: true,
		});
		const pending = optimisticInput({ placement: 'live-tail' });
		overlays.upsertOptimisticInput('chat-1', pending, 1000);
		const echo = entry(1, user('guidance', { clientMessageId: pending.clientMessageId }));
		vi.mocked(getChatMessages).mockImplementation(async request => ({
			chatId: 'chat-1', limit: request.limit ?? 50,
			...page({ messages: [echo, ...assistantEntries(2, 50)], lastOrdinal: 1000 }),
		}));
		try {
			await expect(target === 'initial' ? chat.navigateToWindow('chat-1', 'initial') : chat.navigateToRow(
				{ chatId: 'chat-1', transcriptViewId: 'generation-1', ordinal: 1 }, new AbortController().signal, () => true,
			)).resolves.toBe('loaded');
			expect(chat.entries).toContainEqual(echo);
			expect(chat.optimisticUserInputs).toEqual([]);
			vi.mocked(getChatMessages).mockImplementation(async request => ({
				chatId: 'chat-1', limit: request.limit ?? 50,
				...page({ messages: latest, lastOrdinal: 1000, hasMore: true }),
			}));
			await expect(chat.navigateToWindow('chat-1', 'latest')).resolves.toBe('loaded');
			expect(chat.visibleOptimisticInputs).toEqual([]);
		} finally {
			chat.clearMessages();
			cache.flush();
		}
	});

	it.each([{ direction: 'earlier' }, { direction: 'later' }] as const)('retires an optimistic echo from an applied $direction page', async ({ direction }) => {
		const cache = new ChatTranscriptCache({ limit: 100 });
		const overlays = new ConversationTranscriptOverlayStore();
		const observe = vi.fn((chatId: string, messages: readonly TranscriptMessage[]) => {
			overlays.clearEchoedInputs(chatId, messages);
		});
		const chat = new ActiveTranscriptState(cache, overlays.forChat('chat-1'), { onRecoveredMessages: observe });
		seedTranscript(chat, 'chat-1', 'generation-1', [entry(2, assistant('response'))], {
			lastOrdinal: 3, pageOldestOrdinal: 2, pageNewestOrdinal: 2, nextBeforeOrdinal: 2, hasMore: true,
		});
		chat.hasLaterMessages = true;
		overlays.upsertOptimisticInput('chat-1', optimisticInput(), 3);
		observe.mockClear();
		const echo = entry(direction === 'earlier' ? 1 : 3, user('guidance', { clientMessageId: 'msg-1' }));
		vi.mocked(getChatMessages).mockImplementation(async request => ({
			chatId: 'chat-1', limit: request.limit ?? 50,
			...page({ messages: [echo], lastOrdinal: 3, hasMore: direction === 'later' }),
		}));
		try {
			await expect(direction === 'earlier' ? chat.loadEarlierPage('chat-1') : chat.loadLaterPage('chat-1')).resolves.toBe('loaded');
			expect(chat.entries).toContainEqual(echo);
			expect(observe).toHaveBeenCalledWith('chat-1', [echo]);
			expect(chat.optimisticUserInputs).toEqual([]);
		} finally {
			chat.clearMessages();
			cache.flush();
		}
	});

	it('reuses message projections until their transcript changes', () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat, 'chat-1', 'generation-1', [entry(1, assistant('Synthetic first response'))], {
			lastOrdinal: 1, pageOldestOrdinal: 1, nextBeforeOrdinal: null, hasMore: false,
		});
		const messages = chat.chatMessages;
		const display = chat.displayMessages;
		const visibleRows = chat.visibleRows;
		expect(chat.chatMessages).toBe(messages);
		expect(chat.displayMessages).toBe(display);
		expect(chat.visibleRows).toBe(visibleRows);
		expect(applyMessages(chat, 'chat-1', 'generation-1', [entry(2, assistant('Synthetic second response'))])).toBe('applied');
		expect(chat.chatMessages).toHaveLength(2);
		expect(chat.displayMessages).toHaveLength(2);
		expect(chat.visibleRows).toHaveLength(2);
		expect(messages).toHaveLength(1);
		expect(display).toHaveLength(1);
		expect(visibleRows).toHaveLength(1);
		chat.transcriptCache.flush();
	});

	it('keeps question and subagent projections stable when appending unrelated output', () => {
		const chat = new OverlayBackedTranscript();
		const answer = user('Synthetic answer', { questionReply: {
			questionId: 'question', question: 'Synthetic question', answer: 'Synthetic answer',
		} });
		const subagent = new CodexSubagentToolUseMessage(TS, 'tool', 'list_agents', {});
		seedTranscript(chat, 'chat-1', 'generation-1', [
			entry(1, new AgentSwitchMessage(TS, 'claude', 'codex')),
			entry(2, answer),
			entry(3, subagent),
		], { lastOrdinal: 3, pageOldestOrdinal: 1, nextBeforeOrdinal: null, hasMore: false });
		const index = chat.rowIndex;
		const answers = index.questionAnswers;
		const subagentMessages = index.subagentMessages;
		expect(index.lastOwnershipBoundary).toBe(1);
		expect(answers).toEqual([answer]);
		expect(subagentMessages).toEqual([answer, subagent]);

		expect(applyMessages(chat, 'chat-1', 'generation-1', [entry(4, assistant('Synthetic output'))])).toBe('applied');
		expect(index.questionAnswers).toBe(answers);
		expect(index.subagentMessages).toBe(subagentMessages);
		expect(index.lastOwnershipBoundary).toBe(1);
		chat.transcriptCache.flush();
	});

	it('indexes an appended answer and pairs a new subagent call with its earlier retained result', () => {
		const chat = new OverlayBackedTranscript();
		const result = new ToolResultMessage(TS, 'tool', {}, false);
		const unrelated = new ToolResultMessage(TS, 'other', {}, false);
		seedTranscript(chat, 'chat-1', 'generation-1', [entry(1, result), entry(2, unrelated)], {
			lastOrdinal: 2, pageOldestOrdinal: 1, nextBeforeOrdinal: null, hasMore: false,
		});
		const call = new CodexSubagentToolUseMessage(TS, 'tool', 'list_agents', {});
		const answer = user('Synthetic answer', { questionReply: {
			questionId: 'question', question: 'Synthetic question', answer: 'Synthetic answer',
		} });
		expect(applyMessages(chat, 'chat-1', 'generation-1', [entry(3, call), entry(4, answer)])).toBe('applied');
		expect(chat.rowIndex.questionAnswers).toEqual([answer]);
		expect(chat.rowIndex.subagentMessages).toEqual([result, call, answer]);
		chat.transcriptCache.flush();
	});

	it('does not scan earlier history for optimistic echoes when no input is pending', () => {
		const chat = new OverlayBackedTranscript();
		const message = user('Synthetic earlier input', { clientMessageId: 'earlier-input' });
		const readEarlierMessage = vi.fn(() => message);
		const messages = [
			{ ordinal: 1, get message() { return readEarlierMessage(); } },
			...assistantEntries(2, INITIAL_VISIBLE_MESSAGES + 1),
		];
		seedTranscript(chat, 'chat-1', 'generation-1', messages, {
			lastOrdinal: messages.length, pageOldestOrdinal: 1, nextBeforeOrdinal: null, hasMore: false,
		});
		readEarlierMessage.mockClear();
		expect(chat.visibleRows).toHaveLength(INITIAL_VISIBLE_MESSAGES);
		expect(chat.displayMessageCount).toBe(messages.length);
		expect(readEarlierMessage).not.toHaveBeenCalled();
		chat.upsertOptimisticUserInput(optimisticInput({ clientMessageId: 'earlier-input' }));
		expect(chat.visibleOptimisticInputs).toEqual([]);
		expect(readEarlierMessage).toHaveBeenCalled();
		chat.transcriptCache.flush();
	});

	it('shares immutable ledger entries across split panels without per-panel proxies', () => {
		const first = new OverlayBackedTranscript();
		const second = new OverlayBackedTranscript();
		const original = entry(1, assistant('Synthetic first response'));
		const appended = entry(2, assistant('Synthetic second response'));
		for (const chat of [first, second]) {
			seedTranscript(chat, 'chat-1', 'generation-1', [original], {
				lastOrdinal: 1, pageOldestOrdinal: 1, nextBeforeOrdinal: null, hasMore: false,
			});
			const previous = chat.entries;
			expect(applyMessages(chat, 'chat-1', 'generation-1', [appended])).toBe('applied');
			expect(previous).toHaveLength(1);
			expect(chat.entries).not.toBe(previous);
			expect(chat.entries[0]).toBe(original);
			expect(chat.entries[1]).toBe(appended);
			expect(chat.visibleRows.map((row) => row.id)).toEqual(['generation-1:1', 'generation-1:2']);
			chat.transcriptCache.flush();
		}
		expect(first.entries[0]).toBe(second.entries[0]);
	});

	it('starts with an empty generation cursor', () => {
		const chat = new OverlayBackedTranscript();

		expect(chat.getCursor()).toEqual({ transcriptViewId: '', lastOrdinal: 0 });
		expect(chat.chatMessages).toEqual([]);
		expect(chat.feedMutationClock.dataRevision).toBe(0);
	});

	it('[TLV5-A07-WEB-UNIT-01] restores excluded resend candidates in a fresh transcript state', () => {
		const candidates = [
			{ ordinal: 1, content: 'first', attachmentNames: [] },
			{ ordinal: 2, content: 'second', attachmentNames: ['image.png'] },
		];
		const beforeRestart = new OverlayBackedTranscript();
		beforeRestart.setResendCandidates(candidates);

		beforeRestart.excludeResendCandidate(1);
		expect(beforeRestart.resendCandidates.map((candidate) => candidate.ordinal)).toEqual([2]);
		expect(beforeRestart.excludedResendOrdinals).toEqual([1]);

		const afterRestart = new OverlayBackedTranscript();
		afterRestart.setResendCandidates(candidates);
		expect(afterRestart.excludedResendOrdinals).toEqual([]);
		expect(afterRestart.resendCandidates.map((candidate) => candidate.ordinal)).toEqual([1, 2]);

		afterRestart.excludeResendCandidate(1);
		afterRestart.setResendCandidates([candidates[1]!]);
		expect(afterRestart.excludedResendOrdinals).toEqual([]);
	});

	it('renders degraded history without retaining sequence or cache state', async () => {
		const transcriptCache = new ChatTranscriptCache({ limit: 50 });
		transcriptCache.replace(
			'chat-1',
			'generation-old',
			[entry(1, assistant('stale'))],
			1,
			null,
		);
		vi.mocked(getChatMessages).mockResolvedValueOnce({
			historyState: {
				kind: 'degraded',
				errorCode: 'CARRYOVER_NOT_IMPORTED',
				retryable: false,
			},
			chatId: 'chat-1',
			messages: [],
		});
		const chat = new OverlayBackedTranscript(transcriptCache);

		await chat.loadMessages('chat-1');

		expect(chat.historyState).toEqual({
			kind: 'degraded',
			errorCode: 'CARRYOVER_NOT_IMPORTED',
			retryable: false,
		});
		expect(chat.getCursor()).toEqual({ transcriptViewId: '', lastOrdinal: 0 });
		expect(chat.entries).toEqual([]);
		expect(chat.optimisticUserInputs).toEqual([]);
		expect(chat.visibleRows).toEqual([
			expect.objectContaining({ kind: 'local-notice', noticeType: 'error' }),
		]);
		expect(transcriptCache.get('chat-1')).toBeNull();
		expect(applyMessages(chat, 'chat-1', 'generation-new', [entry(1, assistant('ignored'))]))
			.toBe('gap-detected');
	});

	it('records applied feed mutations by provenance without counting duplicates', () => {
		const chat = new OverlayBackedTranscript();

		applyMessages(chat, 'chat-1', 'generation-1', [entry(1, assistant('hello'))]);
		const liveRevision = chat.feedMutationClock.dataRevision;
		expect(chat.feedMutationClock.lastRevisionByKind['live-append']).toBe(liveRevision);
		expect(chat.feedMutationClock.lastResponseRevisionByMessageType).toEqual({
			'assistant-message': liveRevision,
		});

		const entriesBeforeDuplicate = chat.entries;
		const rowsBeforeDuplicate = chat.visibleRows;
		applyMessages(chat, 'chat-1', 'generation-1', [entry(1, assistant('duplicate'))]);
		expect(chat.feedMutationClock.dataRevision).toBe(liveRevision);
		expect(chat.entries).toBe(entriesBeforeDuplicate);
		expect(chat.visibleRows).toBe(rowsBeforeDuplicate);
		applyMessages(chat, 'chat-1', 'generation-1', [entry(2, user('next prompt'))]);
		expect(chat.feedMutationClock.lastResponseRevisionByMessageType).toEqual({
			'assistant-message': liveRevision,
		});
		applyMessages(chat, 'chat-1', 'generation-1', [
			entry(3, new BashToolUseMessage(TS, 'tool-1', 'pwd')),
		]);
		const toolRevision = chat.feedMutationClock.dataRevision;
		expect(chat.feedMutationClock.lastResponseRevisionByMessageType).toEqual({
			'assistant-message': liveRevision,
			'bash-tool-use': toolRevision,
		});

		chat.appendLocalNotice('warning', 'notice');
		expect(chat.feedMutationClock.lastRevisionByKind['presentation-structure']).toBe(
			chat.feedMutationClock.dataRevision,
		);

		chat.clearMessages();
		expect(chat.feedMutationClock.lastRevisionByKind.replacement).toBe(
			chat.feedMutationClock.dataRevision,
		);
	});

	it('applies same-generation messages by ordinal and ignores duplicates', () => {
		const chat = new OverlayBackedTranscript();

		expect(
			applyMessages(chat, 'chat-1', 'generation-1', [
				entry(1, user('hello')),
				entry(2, assistant('hi')),
			]),
		).toBe('applied');
		expect(
			applyMessages(chat, 'chat-1', 'generation-1', [
				entry(2, assistant('duplicate')),
				entry(3, assistant('next')),
			]),
		).toBe('applied');

		expect(chat.chatMessages.map(contentOf)).toEqual(['hello', 'hi', 'next']);
		expect(chat.getCursor()).toEqual({ transcriptViewId: 'generation-1', lastOrdinal: 3 });
	});

	it('retains a bottom-pinned live transcript without mutation-time compaction', () => {
		const chat = new OverlayBackedTranscript();
		const messageCount = ACTIVE_TRANSCRIPT_RETENTION_LIMIT + 51;

		applyMessages(chat,
			'chat-1',
			'generation-1',
			Array.from({ length: messageCount }, (_, index) =>
				entry(index + 1, assistant(`message-${index + 1}`)),
			),
		);

		expect(chat.chatMessages).toHaveLength(messageCount);
		expect(contentOf(chat.chatMessages[0])).toBe('message-1');
		expect(chat.getCursor()).toEqual({ transcriptViewId: 'generation-1', lastOrdinal: messageCount });
		expect(chat.hasEarlierMessages).toBe(false);
		expect(chat.hasLaterMessages).toBe(false);
		expect(chat.visibleRows).toHaveLength(INITIAL_VISIBLE_MESSAGES);
	});

	it('bounds oversized generation replacements to the recent message window', () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat, 'chat-1', 'generation-old', [entry(1, assistant('original'))], {
			lastOrdinal: 1, pageOldestOrdinal: 1, nextBeforeOrdinal: null, hasMore: false,
		});
		const messageCount = ACTIVE_TRANSCRIPT_RETENTION_LIMIT + 25;
		const messages = Array.from({ length: messageCount }, (_, index) =>
			entry(index + 1, assistant(`message-${index + 1}`)),
		);

		expect(chat.setFromPage('chat-1', page({
			transcriptViewId: 'generation-1', messages, lastOrdinal: messageCount, pageOldestOrdinal: 1,
		}), chat.beginSnapshotLoad())).toBe('applied');

		expect(chat.entries).toHaveLength(ACTIVE_TRANSCRIPT_RETENTION_LIMIT);
		expect(chat.entries[0]?.ordinal).toBe(26);
		expect(chat.entries.at(-1)?.ordinal).toBe(messageCount);
		expect(chat.hasEarlierMessages).toBe(true);
	});

	it('bounds oversized snapshot pages to the recent message window', () => {
		const chat = new OverlayBackedTranscript();
		const messageCount = ACTIVE_TRANSCRIPT_RETENTION_LIMIT + 25;
		const messages = Array.from({ length: messageCount }, (_, index) =>
			entry(index + 1, assistant(`message-${index + 1}`)),
		);
		const epoch = chat.beginSnapshotLoad();

		expect(
			chat.setFromPage(
				'chat-1',
				page({ messages, lastOrdinal: messageCount, pageOldestOrdinal: 1 }),
				epoch,
			),
		).toBe('applied');
		expect(chat.entries).toHaveLength(ACTIVE_TRANSCRIPT_RETENTION_LIMIT);
		expect(chat.entries[0]?.ordinal).toBe(26);
		expect(chat.entries.at(-1)?.ordinal).toBe(messageCount);
		expect(chat.hasEarlierMessages).toBe(true);
	});

	it('[TLV5-UX.05-WEB-UNIT-01] retains expanded live-edge history while selected', () => {
		const chat = new OverlayBackedTranscript();
		const initial = Array.from({ length: ACTIVE_TRANSCRIPT_RETENTION_LIMIT }, (_, index) =>
			entry(index + 1, assistant(`message-${index + 1}`)),
		);
		seedTranscript(chat, 'chat-1', 'generation-1', initial, {
			lastOrdinal: ACTIVE_TRANSCRIPT_RETENTION_LIMIT,
			pageOldestOrdinal: 1,
			nextBeforeOrdinal: null,
			hasMore: false,
		});
		chat.visibleMessageCount = INITIAL_VISIBLE_MESSAGES + 50;
		chat.isUserScrolledUp = false;

		applyMessages(chat,
			'chat-1',
			'generation-1',
			Array.from({ length: 50 }, (_, index) =>
				entry(
					ACTIVE_TRANSCRIPT_RETENTION_LIMIT + index + 1,
					assistant(`message-${ACTIVE_TRANSCRIPT_RETENTION_LIMIT + index + 1}`),
				),
			),
		);

		expect(chat.chatMessages).toHaveLength(ACTIVE_TRANSCRIPT_RETENTION_LIMIT + 50);
		expect(contentOf(chat.chatMessages[0])).toBe('message-1');
		expect(chat.visibleMessageCount).toBe(INITIAL_VISIBLE_MESSAGES + 50);
		expect(chat.hasEarlierMessages).toBe(false);
	});

	it('[TLV5-UX.02-WEB-UNIT-01] preserves both loaded edges while detached live history grows', () => {
		const chat = new OverlayBackedTranscript();
		const initial = Array.from({ length: ACTIVE_TRANSCRIPT_RETENTION_LIMIT }, (_, index) =>
			entry(index + 1, assistant(`message-${index + 1}`)),
		);
		seedTranscript(chat, 'chat-1', 'generation-1', initial, {
			lastOrdinal: ACTIVE_TRANSCRIPT_RETENTION_LIMIT,
			pageOldestOrdinal: 1,
			nextBeforeOrdinal: null,
			hasMore: false,
		});
		chat.isUserScrolledUp = true;

		applyMessages(chat,
			'chat-1',
			'generation-1',
			Array.from({ length: 50 }, (_, index) =>
				entry(
					ACTIVE_TRANSCRIPT_RETENTION_LIMIT + index + 1,
					assistant(`message-${ACTIVE_TRANSCRIPT_RETENTION_LIMIT + index + 1}`),
				),
			),
		);

		expect(chat.entries.map((message) => message.ordinal)).toEqual(
			Array.from({ length: ACTIVE_TRANSCRIPT_RETENTION_LIMIT + 50 }, (_, index) => index + 1),
		);
		expect(chat.lastOrdinal).toBe(ACTIVE_TRANSCRIPT_RETENTION_LIMIT + 50);
		expect(chat.loadedThroughOrdinal).toBe(ACTIVE_TRANSCRIPT_RETENTION_LIMIT + 50);
		expect(chat.hasEarlierMessages).toBe(false);
		expect(chat.hasLaterMessages).toBe(false);
	});

	it.each([
		{
			name: 'descending ordinals',
			messages: [entry(50, assistant('message-50')), entry(49, assistant('message-49'))],
			pageOldestOrdinal: 49,
			pageNewestOrdinal: 50,
		},
		{
			name: 'duplicate ordinals',
			messages: [
				entry(49, assistant('message-49')),
				entry(49, assistant('duplicate-49')),
				entry(50, assistant('message-50')),
			],
			pageOldestOrdinal: 49,
			pageNewestOrdinal: 50,
		},
		{
			name: 'overlap with the loaded interval',
			messages: [entry(50, assistant('message-50')), entry(51, assistant('overlap-51'))],
			pageOldestOrdinal: 50,
			pageNewestOrdinal: 51,
		},
	])('[TLV5-PAGE.03-WEB-UNIT-01] rejects an earlier page with $name before mutating the window', async ({
		messages,
		pageOldestOrdinal,
		pageNewestOrdinal,
	}) => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat,
			'chat-1',
			'generation-1',
			Array.from({ length: 50 }, (_, index) =>
				entry(index + 51, assistant(`message-${index + 51}`)),
			),
			{ lastOrdinal: 100, pageOldestOrdinal: 51, nextBeforeOrdinal: 51, hasMore: true },
		);
		vi.mocked(getChatMessages).mockResolvedValueOnce({
			chatId: 'chat-1',
			limit: 50,
			...page({
				messages,
				lastOrdinal: 100,
				pageOldestOrdinal,
				pageNewestOrdinal,
				hasMore: false,
			}),
		});
		vi.spyOn(console, 'error').mockImplementation(() => {});
		const entriesBeforePage = chat.entries;
		const revisionBeforePage = chat.feedMutationClock.dataRevision;

		await expect(chat.loadEarlierPage('chat-1')).resolves.toBe('failed');
		expect(chat.entries).toBe(entriesBeforePage);
		expect(chat.entries.map((message) => message.ordinal)).toEqual(
			Array.from({ length: 50 }, (_, index) => index + 51),
		);
		expect(chat.feedMutationClock.dataRevision).toBe(revisionBeforePage);
		expect(chat.pageStates.earlier.status).toBe('error');
	});

	it('[TLV5-PAGE.04-WEB-UNIT-01] rejects a later page that overlaps the loaded interval', async () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat, 'chat-1', 'generation-1', assistantEntries(1, 50), {
			lastOrdinal: 100,
			pageOldestOrdinal: 1,
			pageNewestOrdinal: 50,
			nextBeforeOrdinal: null,
			hasMore: false,
		});
		vi.spyOn(console, 'error').mockImplementation(() => {});
		vi.mocked(getChatMessages)
			.mockResolvedValueOnce({
				chatId: 'chat-1',
				limit: 50,
				...page({
					messages: [entry(50, assistant('overlap')), entry(100, assistant('new entry'))],
					lastOrdinal: 100,
					nextBeforeOrdinal: 51,
					hasMore: true,
				}),
			})
			.mockResolvedValueOnce({
				chatId: 'chat-1',
				limit: 50,
				...page({
					messages: assistantEntries(51, 100),
					lastOrdinal: 100,
					nextBeforeOrdinal: 51,
					hasMore: true,
				}),
			});
		const entries = chat.entries;
		const revision = chat.feedMutationClock.dataRevision;

		await expect(chat.loadLaterPage('chat-1')).resolves.toBe('failed');
		expect(getChatMessages).toHaveBeenNthCalledWith(1, {
			chatId: 'chat-1', transcriptViewId: 'generation-1', limit: 50, beforeOrdinal: 101,
		});
		expect(chat.entries).toBe(entries);
		expect(chat.loadedThroughOrdinal).toBe(50);
		expect(chat.feedMutationClock.dataRevision).toBe(revision);
		expect(chat.pageStates.later.status).toBe('error');
		expect(chat.hasLaterMessages).toBe(true);

		await expect(chat.loadLaterPage('chat-1')).resolves.toBe('loaded');
		expect(chat.entries.map((row) => row.ordinal)).toEqual(
			Array.from({ length: 100 }, (_, index) => index + 1),
		);
		expect(chat.loadedThroughOrdinal).toBe(100);
		expect(chat.hasLaterMessages).toBe(false);
	});

	it('[TLV5-UX.01-WEB-UNIT-01] grows one loaded interval across repeated bidirectional paging', async () => {
		const chat = new OverlayBackedTranscript();
		const total = 400;
		seedTranscript(chat,
			'chat-1',
			'generation-1',
			Array.from({ length: 50 }, (_, index) =>
				entry(index + 151, assistant(`message-${index + 151}`)),
			),
			{ lastOrdinal: total, pageOldestOrdinal: 151, pageNewestOrdinal: 200, nextBeforeOrdinal: 151, hasMore: true },
		);
		chat.hasLaterMessages = true;
		vi.mocked(getChatMessages).mockImplementation(async (request) => {
			const limit = request.limit ?? 50;
			const end = Math.min(total, (request.beforeOrdinal ?? total + 1) - 1);
			const start = Math.max(1, end - limit + 1);
			const messages = Array.from({ length: end - start + 1 }, (_, index) =>
				entry(start + index, assistant(`message-${start + index}`)),
			);
			return {
				chatId: 'chat-1',
				limit,
				...page({
					messages,
					lastOrdinal: total,
					pageOldestOrdinal: start,
					hasMore: start > 1,
				}),
			};
		});

		for (let pageIndex = 0; pageIndex < 3; pageIndex += 1) {
			await expect(chat.loadEarlierPage('chat-1')).resolves.toBe('loaded');
		}
		expect(chat.entries[0]?.ordinal).toBe(1);
		expect(chat.entries.at(-1)?.ordinal).toBe(200);
		expect(chat.hasEarlierMessages).toBe(false);
		expect(chat.hasLaterMessages).toBe(true);

		for (let pageIndex = 0; pageIndex < 4; pageIndex += 1) {
			await expect(chat.loadLaterPage('chat-1')).resolves.toBe('loaded');
		}
		expect(chat.entries.map((message) => message.ordinal)).toEqual(
			Array.from({ length: total }, (_, index) => index + 1),
		);
		expect(chat.entries[0]?.ordinal).toBe(1);
		expect(chat.entries.at(-1)?.ordinal).toBe(total);
		expect(chat.hasEarlierMessages).toBe(false);
		expect(chat.hasLaterMessages).toBe(false);
		expect(chat.visibleMessageCount).toBe(total);
	});

	it('does not publish an earlier page to the cache if hidden after transport completes', async () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat, 'chat-1', 'generation-1', assistantEntries(51, 100), {
			lastOrdinal: 100, pageOldestOrdinal: 51, nextBeforeOrdinal: 51, hasMore: true,
		});
		const before = chat.transcriptCache.get('chat-1');
		expect(before?.oldestOrdinal).toBe(51);
		const held = Promise.withResolvers<Awaited<ReturnType<typeof getChatMessages>>>();
		vi.mocked(getChatMessages).mockReturnValueOnce(held.promise);
		const load = chat.loadEarlierPage('chat-1');
		held.resolve({
			chatId: 'chat-1', limit: 50,
			...page({ messages: assistantEntries(1, 50), lastOrdinal: 100, pageNewestOrdinal: 50 }),
		});
		await Promise.resolve();
		chat.invalidatePendingHistoryLoad();
		await expect(load).resolves.toBe('invalidated');
		expect(chat.transcriptCache.get('chat-1')).toEqual(before);
	});

	it('stages a fetched earlier page until its application gate opens', async () => {
		const chat = new OverlayBackedTranscript();
		const current = assistantEntries(51, 100);
		seedTranscript(chat, 'chat-1', 'generation-1', current, {
			lastOrdinal: 100,
			pageOldestOrdinal: 51,
			pageNewestOrdinal: 100,
			nextBeforeOrdinal: 51,
			hasMore: true,
		});
		const entriesBeforeLoad = chat.entries;
		vi.mocked(getChatMessages).mockResolvedValueOnce({
			chatId: 'chat-1',
			limit: 50,
			...page({
				messages: assistantEntries(1, 50),
				lastOrdinal: 100,
				pageOldestOrdinal: 1,
				pageNewestOrdinal: 50,
				nextBeforeOrdinal: null,
				hasMore: false,
			}),
		});
		let releaseApplication!: (decision: 'apply' | 'invalidated') => void;
		let applicationGateStarted!: () => void;
		const gateStarted = new Promise<void>((resolve) => (applicationGateStarted = resolve));
		const application = new Promise<'apply' | 'invalidated'>((resolve) => {
			releaseApplication = resolve;
		});
		const revision = chat.feedMutationClock.dataRevision;

		const load = chat.loadEarlierPage('chat-1', {
			applicationGate: async () => {
				applicationGateStarted();
				return application;
			},
		});
		await gateStarted;

		expect(getChatMessages).toHaveBeenCalledOnce();
		expect(chat.entries).toBe(entriesBeforeLoad);
		expect(chat.nextBeforeOrdinal).toBe(51);
		expect(chat.feedMutationClock.dataRevision).toBe(revision);
		expect(chat.pageStates.earlier.status).toBe('loading');

		releaseApplication('apply');
		await expect(load).resolves.toBe('loaded');
		expect(chat.entries.map((message) => message.ordinal)).toEqual(
			Array.from({ length: 100 }, (_, index) => index + 1),
		);
		expect(chat.nextBeforeOrdinal).toBeNull();
		expect(chat.feedMutationClock.dataRevision).toBe(revision + 1);
	});

	it('stages a fetched later page until its application gate opens', async () => {
		const chat = new OverlayBackedTranscript();
		const current = assistantEntries(1, 50);
		seedTranscript(chat, 'chat-1', 'generation-1', current, {
			lastOrdinal: 100,
			pageOldestOrdinal: 1,
			pageNewestOrdinal: 50,
			nextBeforeOrdinal: null,
			hasMore: false,
		});
		const entriesBeforeLoad = chat.entries;
		vi.mocked(getChatMessages).mockResolvedValueOnce({
			chatId: 'chat-1',
			limit: 50,
			...page({
				messages: assistantEntries(51, 100),
				lastOrdinal: 100,
				pageOldestOrdinal: 51,
				pageNewestOrdinal: 100,
				nextBeforeOrdinal: 51,
				hasMore: true,
			}),
		});
		let releaseApplication!: () => void;
		let applicationGateStarted!: () => void;
		const gateStarted = new Promise<void>((resolve) => (applicationGateStarted = resolve));
		const application = new Promise<'apply'>((resolve) => {
			releaseApplication = () => resolve('apply');
		});
		const revision = chat.feedMutationClock.dataRevision;

		const load = chat.loadLaterPage('chat-1', {
			applicationGate: async () => {
				applicationGateStarted();
				return application;
			},
		});
		await gateStarted;

		expect(getChatMessages).toHaveBeenCalledOnce();
		expect(chat.entries).toBe(entriesBeforeLoad);
		expect(chat.loadedThroughOrdinal).toBe(50);
		expect(chat.feedMutationClock.dataRevision).toBe(revision);
		expect(chat.pageStates.later.status).toBe('loading');

		releaseApplication();
		await expect(load).resolves.toBe('loaded');
		expect(chat.entries.map((message) => message.ordinal)).toEqual(
			Array.from({ length: 100 }, (_, index) => index + 1),
		);
		expect(chat.loadedThroughOrdinal).toBe(100);
		expect(chat.hasLaterMessages).toBe(false);
		expect(chat.feedMutationClock.dataRevision).toBe(revision + 1);
	});

	it('discards a fetched page whose application gate is invalidated', async () => {
		const chat = new OverlayBackedTranscript();
		const current = assistantEntries(51, 100);
		seedTranscript(chat, 'chat-1', 'generation-1', current, {
			lastOrdinal: 100,
			pageOldestOrdinal: 51,
			pageNewestOrdinal: 100,
			nextBeforeOrdinal: 51,
			hasMore: true,
		});
		const entriesBeforeLoad = chat.entries;
		vi.mocked(getChatMessages).mockResolvedValueOnce({
			chatId: 'chat-1',
			limit: 50,
			...page({
				messages: assistantEntries(1, 50),
				lastOrdinal: 100,
				pageOldestOrdinal: 1,
				pageNewestOrdinal: 50,
				nextBeforeOrdinal: null,
				hasMore: false,
			}),
		});

		await expect(
			chat.loadEarlierPage('chat-1', {
				applicationGate: async () => 'invalidated',
			}),
		).resolves.toBe('invalidated');

		expect(chat.entries).toBe(entriesBeforeLoad);
		expect(chat.nextBeforeOrdinal).toBe(51);
		expect(chat.hasEarlierMessages).toBe(true);
		expect(chat.pageStates.earlier.status).toBe('idle');
	});

	it('[TLV5-PAGE.09-WEB-UNIT-01] crosses several hidden raw budgets before delivering visible earlier rows', async () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat, 'chat-1', 'generation-1', assistantEntries(2_001, 2_050), {
			lastOrdinal: 2_050,
			pageOldestOrdinal: 2_001,
			pageNewestOrdinal: 2_050,
			nextBeforeOrdinal: 2_001,
			hasMore: true,
		});
		const entriesBeforeLoad = chat.entries;
		const revisionBeforeLoad = chat.feedMutationClock.dataRevision;
		const sparseVisibleOrdinals: number[] = [];
		const rawContinuations: number[] = [];
		vi.mocked(getChatMessages).mockImplementation(async (request) => {
			expect(chat.entries).toBe(entriesBeforeLoad);
			const limit = request.limit ?? 50;
			const pageNewestOrdinal = (request.beforeOrdinal ?? 0) - 1;
			const nextBeforeOrdinal = pageNewestOrdinal - limit + 1;
			sparseVisibleOrdinals.push(pageNewestOrdinal);
			rawContinuations.push(nextBeforeOrdinal);
			return {
				chatId: 'chat-1',
				limit,
				...page({
					messages: [entry(pageNewestOrdinal, assistant(`sparse-${pageNewestOrdinal}`))],
					lastOrdinal: 2_050,
					pageOldestOrdinal: pageNewestOrdinal,
					pageNewestOrdinal,
					nextBeforeOrdinal,
					hasMore: true,
				}),
			};
		});

		await expect(chat.loadEarlierPage('chat-1')).resolves.toBe('loaded');

		const requests = vi.mocked(getChatMessages).mock.calls.map(([request]) => request);
		expect(requests).toHaveLength(50);
		expect(requests.map((request) => request.limit)).toEqual(
			Array.from({ length: 50 }, (_, index) => 50 - index),
		);
		expect(requests[0]?.beforeOrdinal).toBe(2_001);
		for (let index = 1; index < requests.length; index += 1) {
			expect(requests[index]?.beforeOrdinal).toBe(rawContinuations[index - 1]);
		}
		expect(rawContinuations.at(-1)).toBe(726);
		expect(chat.entries.map((message) => message.ordinal)).toEqual([
			...[...sparseVisibleOrdinals].reverse(),
			...Array.from({ length: 50 }, (_, index) => index + 2_001),
		]);
		expect(chat.nextBeforeOrdinal).toBe(726);
		expect(chat.hasEarlierMessages).toBe(true);
		expect(chat.hasLaterMessages).toBe(false);
		expect(chat.feedMutationClock.dataRevision).toBe(revisionBeforeLoad + 1);
	});

	it('[TLV5-PAGE.09-WEB-UNIT-03] fills one later-page action across sparse raw budgets before mutating the interval', async () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat, 'chat-1', 'generation-1', assistantEntries(1, 50), {
			lastOrdinal: 2_000,
			pageOldestOrdinal: 1,
			pageNewestOrdinal: 50,
			nextBeforeOrdinal: null,
			hasMore: false,
		});
		chat.hasLaterMessages = true;
		const entriesBeforeLoad = chat.entries;
		const revisionBeforeLoad = chat.feedMutationClock.dataRevision;
		const sparseVisibleOrdinals: number[] = [];
		vi.mocked(getChatMessages).mockImplementation(async (request) => {
			expect(chat.entries).toBe(entriesBeforeLoad);
			const limit = request.limit ?? 50;
			const pageNewestOrdinal = (request.beforeOrdinal ?? 0) - 1;
			const nextBeforeOrdinal = pageNewestOrdinal - limit + 1;
			sparseVisibleOrdinals.push(pageNewestOrdinal);
			return {
				chatId: 'chat-1',
				limit,
				...page({
					messages: [entry(pageNewestOrdinal, assistant(`sparse-${pageNewestOrdinal}`))],
					lastOrdinal: 2_000,
					pageOldestOrdinal: pageNewestOrdinal,
					pageNewestOrdinal,
					nextBeforeOrdinal,
					hasMore: true,
				}),
			};
		});

		await expect(chat.loadLaterPage('chat-1')).resolves.toBe('loaded');

		const requests = vi.mocked(getChatMessages).mock.calls.map(([request]) => request);
		expect(requests).toHaveLength(50);
		expect(requests.map((request) => request.limit)).toEqual(
			Array.from({ length: 50 }, (_, index) => 50 - index),
		);
		expect(requests[0]?.beforeOrdinal).toBe(101);
		expect(sparseVisibleOrdinals.at(-1)).toBe(1_325);
		expect(chat.entries.map((message) => message.ordinal)).toEqual([
			...Array.from({ length: 50 }, (_, index) => index + 1),
			...sparseVisibleOrdinals,
		]);
		expect(chat.loadedThroughOrdinal).toBe(1_325);
		expect(chat.hasLaterMessages).toBe(true);
		expect(chat.feedMutationClock.dataRevision).toBe(revisionBeforeLoad + 1);
	});

	it('[TLV5-PAGE.09-WEB-UNIT-04] [TLV5-L09.03-WEB-UNIT-01] marks only the active newest request across trailing hidden raw budgets', async () => {
		const chat = new OverlayBackedTranscript();
		const revisionBeforeLoad = chat.feedMutationClock.dataRevision;
		vi.mocked(getChatMessages)
			.mockResolvedValueOnce({
				chatId: 'chat-1',
				limit: 50,
				...page({
					messages: [],
					lastOrdinal: 150,
					pageOldestOrdinal: 0,
					pageNewestOrdinal: 150,
					nextBeforeOrdinal: 101,
					hasMore: true,
				}),
			})
			.mockResolvedValueOnce({
				chatId: 'chat-1',
				limit: 50,
				...page({
					messages: [],
					lastOrdinal: 150,
					pageOldestOrdinal: 0,
					pageNewestOrdinal: 100,
					nextBeforeOrdinal: 51,
					hasMore: true,
				}),
			})
			.mockResolvedValueOnce({
				chatId: 'chat-1',
				limit: 50,
				...page({
					messages: assistantEntries(1, 50),
					lastOrdinal: 150,
					pageOldestOrdinal: 1,
					pageNewestOrdinal: 50,
					nextBeforeOrdinal: null,
					hasMore: false,
				}),
			});

		await expect(
			chat.loadMessages('chat-1', { purpose: 'activation' }),
		).resolves.toHaveLength(50);

		expect(vi.mocked(getChatMessages).mock.calls.map(([request]) => request)).toEqual([
			{ chatId: 'chat-1', limit: 50, purpose: 'activation' },
			{ chatId: 'chat-1', limit: 50, beforeOrdinal: 101, transcriptViewId: 'generation-1' },
			{ chatId: 'chat-1', limit: 50, beforeOrdinal: 51, transcriptViewId: 'generation-1' },
		]);
		expect(chat.entries.map((message) => message.ordinal)).toEqual(
			Array.from({ length: 50 }, (_, index) => index + 1),
		);
		expect(chat.loadedThroughOrdinal).toBe(150);
		expect(chat.nextBeforeOrdinal).toBeNull();
		expect(chat.hasEarlierMessages).toBe(false);
		expect(chat.feedMutationClock.dataRevision).toBe(revisionBeforeLoad + 1);
		expect(chat.transcriptCache.get('chat-1')?.nextBeforeOrdinal).toBeNull();
	});

	it('[TLV5-L09.03-WEB-BACKGROUND-01] [TLV5-L09.03-WEB-PREVIEW-01] [TLV5-PAGE.09-WEB-BACKGROUND-01] [TLV5-PAGE.09-WEB-WINDOW-PREVIEW-01] fills a rendered panel across hidden raw budgets without activation', async () => {
		const chat = new OverlayBackedTranscript();
		vi.mocked(getChatMessages)
			.mockResolvedValueOnce({
				chatId: 'chat-1',
				limit: 50,
				...page({
					messages: [],
					lastOrdinal: 150,
					pageOldestOrdinal: 0,
					pageNewestOrdinal: 150,
					nextBeforeOrdinal: 101,
					hasMore: true,
				}),
			})
			.mockResolvedValueOnce({
				chatId: 'chat-1',
				limit: 50,
				...page({
					messages: [],
					lastOrdinal: 150,
					pageOldestOrdinal: 0,
					pageNewestOrdinal: 100,
					nextBeforeOrdinal: 51,
					hasMore: true,
				}),
			})
			.mockResolvedValueOnce({
				chatId: 'chat-1',
				limit: 50,
				...page({
					messages: assistantEntries(1, 50),
					lastOrdinal: 150,
					pageOldestOrdinal: 1,
					pageNewestOrdinal: 50,
					nextBeforeOrdinal: null,
					hasMore: false,
				}),
			});

		await expect(chat.loadMessages('chat-1')).resolves.toHaveLength(50);

		expect(vi.mocked(getChatMessages).mock.calls.map(([request]) => request)).toEqual([
			{ chatId: 'chat-1', limit: 50 },
			{ chatId: 'chat-1', limit: 50, beforeOrdinal: 101, transcriptViewId: 'generation-1' },
			{ chatId: 'chat-1', limit: 50, beforeOrdinal: 51, transcriptViewId: 'generation-1' },
		]);
		expect(chat.entries.map((message) => message.ordinal)).toEqual(
			Array.from({ length: 50 }, (_, index) => index + 1),
		);
		expect(chat.loadedThroughOrdinal).toBe(150);
		expect(chat.nextBeforeOrdinal).toBeNull();
	});

	it('[TLV5-PAGE.10-WEB-UNIT-01] rejects a stalled raw continuation before mutating the loaded interval', async () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat, 'chat-1', 'generation-1', assistantEntries(251, 300), {
			lastOrdinal: 300,
			pageOldestOrdinal: 251,
			pageNewestOrdinal: 300,
			nextBeforeOrdinal: 251,
			hasMore: true,
		});
		const before = chat.entries;
		const beforeNextBeforeOrdinal = chat.nextBeforeOrdinal;
		const beforeHasEarlierMessages = chat.hasEarlierMessages;
		const beforeCacheCursor = chat.transcriptCache.get('chat-1')?.nextBeforeOrdinal;
		vi.mocked(getChatMessages).mockResolvedValueOnce({
			chatId: 'chat-1',
			limit: 50,
			...page({
				messages: [],
				lastOrdinal: 300,
				pageOldestOrdinal: 0,
				pageNewestOrdinal: 250,
				nextBeforeOrdinal: 251,
				hasMore: true,
			}),
		});
		vi.spyOn(console, 'error').mockImplementation(() => {});

		await expect(chat.loadEarlierPage('chat-1')).resolves.toBe('failed');

		expect(getChatMessages).toHaveBeenCalledOnce();
		expect(chat.entries).toBe(before);
		expect(chat.entries.map((message) => message.ordinal)).toEqual(
			Array.from({ length: 50 }, (_, index) => index + 251),
		);
		expect(chat.nextBeforeOrdinal).toBe(beforeNextBeforeOrdinal);
		expect(chat.hasEarlierMessages).toBe(beforeHasEarlierMessages);
		expect(chat.transcriptCache.get('chat-1')?.nextBeforeOrdinal).toBe(beforeCacheCursor);
	});

	it('[TLV5-PAGE.09-WEB-UNIT-02] resumes a hidden-only earlier continuation after chat switch', async () => {
		const transcriptCache = new ChatTranscriptCache({ limit: 50 });
		const chat = new OverlayBackedTranscript(transcriptCache);
		seedTranscript(chat, 'chat-1', 'generation-1', assistantEntries(251, 300), {
			lastOrdinal: 300,
			pageOldestOrdinal: 251,
			pageNewestOrdinal: 300,
			nextBeforeOrdinal: 251,
			hasMore: true,
		});

		let releaseHeldPage!: (value: Awaited<ReturnType<typeof getChatMessages>>) => void;
		let markHeldRequest!: () => void;
		const heldRequestStarted = new Promise<void>((resolve) => {
			markHeldRequest = resolve;
		});
		vi.mocked(getChatMessages)
			.mockResolvedValueOnce({
				chatId: 'chat-1',
				limit: 50,
				...page({
					messages: [],
					lastOrdinal: 300,
					pageOldestOrdinal: 0,
					pageNewestOrdinal: 250,
					nextBeforeOrdinal: 201,
					hasMore: true,
				}),
			})
			.mockImplementationOnce(() => {
				markHeldRequest();
				return new Promise((resolve) => {
					releaseHeldPage = resolve;
				});
			})
			.mockResolvedValueOnce({
				chatId: 'chat-1',
				limit: 50,
				...page({
					messages: assistantEntries(151, 200),
					lastOrdinal: 300,
					pageOldestOrdinal: 151,
					pageNewestOrdinal: 200,
					nextBeforeOrdinal: 151,
					hasMore: true,
				}),
			});

		const interruptedLoad = chat.loadEarlierPage('chat-1');
		const firstPhase = await Promise.race([
			interruptedLoad.then((result) => ({ kind: 'completed' as const, result })),
			heldRequestStarted.then(() => ({ kind: 'continued' as const })),
		]);
		expect(firstPhase).toEqual({ kind: 'continued' });
		expect(vi.mocked(getChatMessages).mock.calls[1]?.[0].beforeOrdinal).toBe(201);

		expect(chat.activateChat('chat-2')).toBeNull();
		releaseHeldPage({
			chatId: 'chat-1',
			limit: 50,
			...page({
				messages: assistantEntries(151, 200),
				lastOrdinal: 300,
				pageOldestOrdinal: 151,
				pageNewestOrdinal: 200,
				nextBeforeOrdinal: 151,
				hasMore: true,
			}),
		});
		await expect(interruptedLoad).resolves.toBe('invalidated');

		expect(chat.activateChat('chat-1')).toEqual({ count: 50, stale: false });
		expect(chat.entries.map((message) => message.ordinal)).toEqual(
			Array.from({ length: 50 }, (_, index) => index + 251),
		);
		await expect(chat.loadEarlierPage('chat-1')).resolves.toBe('loaded');

		expect(vi.mocked(getChatMessages).mock.calls[2]?.[0].beforeOrdinal).toBe(201);
		expect(chat.entries.map((message) => message.ordinal)).toEqual([
			...Array.from({ length: 50 }, (_, index) => index + 151),
			...Array.from({ length: 50 }, (_, index) => index + 251),
		]);
	});

	it('[TLV5-UX.03-WEB-UNIT-01] keeps the loaded later edge when earlier paging expands a detached window', async () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat,
			'chat-1',
			'generation-1',
			Array.from({ length: ACTIVE_TRANSCRIPT_RETENTION_LIMIT }, (_, index) =>
				entry(index + 201, assistant(`message-${index + 201}`)),
			),
			{ lastOrdinal: 400, pageOldestOrdinal: 201, nextBeforeOrdinal: 201, hasMore: true },
		);
		chat.isUserScrolledUp = true;
		vi.mocked(getChatMessages).mockResolvedValueOnce({
			chatId: 'chat-1',
			limit: 50,
			...page({
				messages: Array.from({ length: 50 }, (_, index) =>
					entry(index + 151, assistant(`message-${index + 151}`)),
				),
				lastOrdinal: 400,
				pageOldestOrdinal: 151,
				pageNewestOrdinal: 200,
				hasMore: true,
			}),
		});

		await expect(chat.loadEarlierPage('chat-1')).resolves.toBe('loaded');

		expect(chat.entries.map((message) => message.ordinal)).toEqual(
			Array.from({ length: 250 }, (_, index) => index + 151),
		);
		expect(chat.loadedThroughOrdinal).toBe(400);
		expect(chat.hasLaterMessages).toBe(false);
	});

	it('fails an earlier page that claims more history without advancing', async () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat, 'chat-1', 'generation-1', [entry(51, assistant('message-51'))], {
			lastOrdinal: 100,
			pageOldestOrdinal: 51,
			nextBeforeOrdinal: 51,
			hasMore: true,
		});
		vi.mocked(getChatMessages).mockResolvedValueOnce({
			chatId: 'chat-1',
			limit: 50,
			...page({
				messages: [entry(51, assistant('duplicate-51'))],
				lastOrdinal: 100,
				pageOldestOrdinal: 51,
				hasMore: true,
			}),
		});
		vi.spyOn(console, 'error').mockImplementation(() => {});

		await expect(chat.loadEarlierPage('chat-1')).resolves.toBe('failed');
		expect(chat.pageStates.earlier).toMatchObject({
			status: 'error',
			error: 'Transcript page did not make valid bounded progress',
		});
		expect(chat.chatMessages).toHaveLength(1);
	});

	it('fails an empty earlier page that still claims more history', async () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat, 'chat-1', 'generation-1', [entry(51, assistant('message-51'))], {
			lastOrdinal: 100,
			pageOldestOrdinal: 51,
			nextBeforeOrdinal: 51,
			hasMore: true,
		});
		vi.mocked(getChatMessages).mockResolvedValueOnce({
			chatId: 'chat-1',
			limit: 50,
			...page({ messages: [], lastOrdinal: 100, pageOldestOrdinal: 0, hasMore: true }),
		});
		vi.spyOn(console, 'error').mockImplementation(() => {});

		await expect(chat.loadEarlierPage('chat-1')).resolves.toBe('failed');
		expect(chat.pageStates.earlier).toMatchObject({
			status: 'error',
			error: 'Transcript page did not make valid bounded progress',
		});
		expect(chat.hasEarlierMessages).toBe(true);
	});

	it('[TLV5-PAGE.06-WEB-UNIT-01] retains an earlier failure while its explicit retry is loading', async () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat, 'chat-1', 'generation-1', [entry(51, assistant('message-51'))], {
			lastOrdinal: 100,
			pageOldestOrdinal: 51,
			nextBeforeOrdinal: 51,
			hasMore: true,
		});
		vi.mocked(getChatMessages).mockRejectedValueOnce(new Error('network unavailable'));
		vi.spyOn(console, 'error').mockImplementation(() => {});

		await expect(chat.loadEarlierPage('chat-1')).resolves.toBe('failed');
		let resolveRetry!: (value: Awaited<ReturnType<typeof getChatMessages>>) => void;
		vi.mocked(getChatMessages).mockReturnValueOnce(
			new Promise((resolve) => {
				resolveRetry = resolve;
			}),
		);
		const retry = chat.loadEarlierPage('chat-1');

		expect(chat.pageStates.earlier).toEqual({
			status: 'loading',
			error: 'network unavailable',
		});
		resolveRetry({
			chatId: 'chat-1',
			limit: 50,
			...page({
				messages: [entry(50, assistant('message-50'))],
				lastOrdinal: 100,
				pageOldestOrdinal: 50,
				hasMore: false,
			}),
		});
		await expect(retry).resolves.toBe('loaded');
		expect(chat.pageStates.earlier).toEqual({ status: 'idle', error: null });
	});

	it('invalidates an earlier page when gap recovery replaces the loaded window', async () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat,
			'chat-1',
			'generation-1',
			Array.from({ length: 50 }, (_, index) =>
				entry(index + 51, assistant(`message-${index + 51}`)),
			),
			{ lastOrdinal: 100, pageOldestOrdinal: 51, nextBeforeOrdinal: 51, hasMore: true },
		);
		let resolveEarlier!: (value: Awaited<ReturnType<typeof getChatMessages>>) => void;
		vi.mocked(getChatMessages).mockReturnValueOnce(
			new Promise((resolve) => {
				resolveEarlier = resolve;
			}),
		);
		const earlierLoad = chat.loadEarlierPage('chat-1');

		chat.entries = Array.from({ length: 50 }, (_, index) =>
			entry(index + 1, assistant(`stale-${index + 1}`)),
		);
		chat.lastOrdinal = 50;
		expect(applyMessages(chat, 'chat-1', 'generation-1', [entry(101, assistant('live'))])).toBe(
			'applied',
		);
		resolveEarlier({
			chatId: 'chat-1',
			limit: 50,
			...page({
				messages: Array.from({ length: 50 }, (_, index) =>
					entry(index + 1, assistant(`earlier-${index + 1}`)),
				),
				lastOrdinal: 101,
				pageOldestOrdinal: 1,
				hasMore: false,
			}),
		});

		await expect(earlierLoad).resolves.toBe('invalidated');
		expect(chat.entries.map((message) => message.ordinal)).toEqual(
			Array.from({ length: 51 }, (_, index) => index + 51),
		);
	});

	it('signals generation changes without replacing the current generation', () => {
		const chat = new OverlayBackedTranscript();
		applyMessages(chat, 'chat-1', 'generation-1', [entry(1, user('old'))]);

		const result = applyMessages(chat, 'chat-1', 'generation-2', [entry(1, assistant('fresh'))]);

		expect(result).toBe('view-changed');
		expect(chat.chatMessages.map(contentOf)).toEqual(['old']);
		expect(chat.getCursor()).toEqual({ transcriptViewId: 'generation-1', lastOrdinal: 1 });
	});

	it.each([
		{
			name: 'another transcript view',
			transcriptViewId: 'generation-2',
			ordinal: 1,
			expectedResult: 'view-changed' as const,
		},
		{
			name: 'a noncontiguous ordinal range',
			transcriptViewId: 'generation-1',
			ordinal: 3,
			expectedResult: 'gap-detected' as const,
		},
	])(
		'does not acknowledge an optimistic input from $name',
		({ transcriptViewId, ordinal, expectedResult }) => {
			const chat = new OverlayBackedTranscript();
			applyMessages(chat, 'chat-1', 'generation-1', [entry(1, assistant('current'))]);
			chat.upsertOptimisticUserInput(optimisticInput());

			const result = applyMessages(chat, 'chat-1', transcriptViewId, [
				entry(ordinal, user('rejected echo', { clientMessageId: 'msg-1' })),
			]);

			expect(result).toBe(expectedResult);
			expect(chat.optimisticUserInputs).toEqual([optimisticInput()]);
			expect(chat.displayMessages.map(contentOf)).toEqual(['current', 'optimistic']);
		},
	);

	it('places a new optimistic input after the durable tail despite timestamp skew', () => {
		const chat = new OverlayBackedTranscript();
		applyMessages(chat, 'chat-1', 'generation-1', [
			entry(1, new AssistantMessage('2099-01-01T00:00:00.000Z', 'durable tail')),
		]);

		chat.upsertOptimisticUserInput(optimisticInput({
			createdAt: '2000-01-01T00:00:00.000Z',
		}));

		expect(chat.displayMessages.map(contentOf)).toEqual(['durable tail', 'optimistic']);
		expect(chat.visibleRows.map((row) => row.id)).toEqual([
			'generation-1:1',
			'optimistic:msg-1',
		]);
	});

	it('preserves optimistic submission order despite timestamp skew', () => {
		const chat = new OverlayBackedTranscript();
		chat.upsertOptimisticUserInput(optimisticInput({
			clientMessageId: 'msg-first',
			content: 'first submitted',
			createdAt: '2099-01-01T00:00:00.000Z',
		}));
		chat.upsertOptimisticUserInput(optimisticInput({
			clientMessageId: 'msg-second',
			content: 'second submitted',
			createdAt: '2000-01-01T00:00:00.000Z',
		}));

		expect(chat.displayMessages.map(contentOf)).toEqual([
			'first submitted',
			'second submitted',
		]);
		expect(chat.visibleRows.map((row) => row.id)).toEqual([
			'optimistic:msg-first',
			'optimistic:msg-second',
		]);
	});

	it('places durable rows between the optimistic submissions they separate', () => {
		const chat = new OverlayBackedTranscript();
		applyMessages(chat, 'chat-1', 'generation-1', [
			entry(1, new AssistantMessage('2099-01-01T00:00:00.000Z', 'durable first')),
		]);
		chat.upsertOptimisticUserInput(optimisticInput({
			clientMessageId: 'msg-first',
			content: 'first submitted',
			createdAt: '2000-01-01T00:00:00.000Z',
		}));

		applyMessages(chat, 'chat-1', 'generation-1', [
			entry(2, new AssistantMessage('1990-01-01T00:00:00.000Z', 'durable between')),
		]);
		chat.upsertOptimisticUserInput(optimisticInput({
			clientMessageId: 'msg-second',
			content: 'second submitted',
			createdAt: '1980-01-01T00:00:00.000Z',
		}));

		expect(chat.displayMessages.map(contentOf)).toEqual([
			'durable first',
			'first submitted',
			'durable between',
			'second submitted',
		]);
		expect(chat.visibleRows.map((row) => row.id)).toEqual([
			'generation-1:1',
			'optimistic:msg-first',
			'generation-1:2',
			'optimistic:msg-second',
		]);
	});

	it('updates an optimistic retry without changing its submission position', () => {
		const chat = new OverlayBackedTranscript();
		chat.upsertOptimisticUserInput(optimisticInput({
			clientMessageId: 'msg-first',
			content: 'first submitted',
		}));
		chat.upsertOptimisticUserInput(optimisticInput({
			clientMessageId: 'msg-second',
			content: 'second submitted',
		}));

		chat.upsertOptimisticUserInput(optimisticInput({
			clientMessageId: 'msg-first',
			content: 'first retry',
			createdAt: '2099-01-01T00:00:00.000Z',
			delivery: 'delivered',
		}));

		expect(chat.displayMessages.map(contentOf)).toEqual([
			'first retry',
			'second submitted',
		]);
		expect(chat.visibleRows.map((row) => row.id)).toEqual([
			'optimistic:msg-first',
			'optimistic:msg-second',
		]);
	});

	it('keeps a later optimistic submission after an earlier durable echo', () => {
		const chat = new OverlayBackedTranscript();
		applyMessages(chat, 'chat-1', 'generation-1', [entry(1, assistant('durable tail'))]);
		chat.upsertOptimisticUserInput(optimisticInput({
			clientMessageId: 'msg-first',
			content: 'first submitted',
		}));
		chat.upsertOptimisticUserInput(optimisticInput({
			clientMessageId: 'msg-second',
			content: 'second submitted',
		}));

		applyMessages(chat, 'chat-1', 'generation-1', [
			entry(2, user('first submitted', { clientMessageId: 'msg-first' })),
		]);

		expect(chat.displayMessages.map(contentOf)).toEqual([
			'durable tail',
			'first submitted',
			'second submitted',
		]);
		expect(chat.visibleRows.map((row) => row.id)).toEqual([
			'generation-1:1',
			'generation-1:2',
			'optimistic:msg-second',
		]);
	});

	it('preserves optimistic gaps while durable echoes and provider rows interleave', () => {
		const chat = new OverlayBackedTranscript();
		applyMessages(chat, 'chat-1', 'generation-1', [entry(1, assistant('durable tail'))]);
		for (const [clientMessageId, content] of [
			['msg-a', 'submitted a'],
			['msg-b', 'submitted b'],
			['msg-c', 'submitted c'],
			['msg-d', 'submitted d'],
		] as const) {
			chat.upsertOptimisticUserInput(optimisticInput({ clientMessageId, content }));
		}

		applyMessages(chat, 'chat-1', 'generation-1', [
			entry(2, user('submitted a', { clientMessageId: 'msg-a' })),
			entry(3, user('submitted c', { clientMessageId: 'msg-c' })),
			entry(4, assistant('provider output')),
		]);

		expect(chat.displayMessages.map(contentOf)).toEqual([
			'durable tail',
			'submitted a',
			'submitted b',
			'submitted c',
			'submitted d',
			'provider output',
		]);
		expect(chat.visibleRows.map((row) => row.id)).toEqual([
			'generation-1:1',
			'generation-1:2',
			'optimistic:msg-b',
			'generation-1:3',
			'optimistic:msg-d',
			'generation-1:4',
		]);

		applyMessages(chat, 'chat-1', 'generation-1', [
			entry(5, user('submitted b', { clientMessageId: 'msg-b' })),
		]);

		expect(chat.displayMessages.map(contentOf)).toEqual([
			'durable tail',
			'submitted a',
			'submitted c',
			'provider output',
			'submitted b',
			'submitted d',
		]);
		expect(chat.visibleRows.map((row) => row.id)).toEqual([
			'generation-1:1',
			'generation-1:2',
			'generation-1:3',
			'generation-1:4',
			'generation-1:5',
			'optimistic:msg-d',
		]);
	});

	it('renders local messages as transient display-only rows', () => {
		const chat = new OverlayBackedTranscript();
		applyMessages(chat, 'chat-1', 'generation-1', [entry(1, user('server'))]);

		chat.appendLocalNotice('progress', 'local status');
		chat.appendLocalNotice('error', 'local error');

		expect(chat.chatMessages.map(contentOf)).toEqual(['server']);
		expect(chat.visibleRows.map(rowContentOf)).toEqual(['server', 'local status', 'local error']);
		expect(chat.visibleRows.at(-2)).toMatchObject({ kind: 'local-notice', noticeType: 'progress' });
		expect(chat.visibleRows.at(-1)).toMatchObject({ kind: 'local-notice', noticeType: 'error' });
	});

	it('clears transient local messages when an optimistic user input is submitted', () => {
		const chat = new OverlayBackedTranscript();
		applyMessages(chat, 'chat-1', 'generation-1', [entry(1, user('server'))]);
		chat.appendLocalNotice('warning', 'Chat interrupted by user.');
		const noticeBottomRowId = chat.visibleRows.at(-1)?.id;
		expect(chat.displayMessageCount).toBe(2);
		expect(noticeBottomRowId).toMatch(/^local_/);

		chat.upsertOptimisticUserInput({
			chatId: 'chat-1',
			clientMessageId: 'msg-1',
			content: 'continue',
			createdAt: '2026-06-01T00:00:01.000Z',
			delivery: 'pending',
		});

		expect(chat.visibleRows.map(rowContentOf)).toEqual(['server', 'continue']);
		expect(chat.displayMessageCount).toBe(2);
		expect(chat.visibleRows.at(-1)?.id).toBe('optimistic:msg-1');
		expect(chat.visibleRows.at(-1)?.id).not.toBe(noticeBottomRowId);
	});

	it('marks an optimistic row awaiting delivery until the request comes back', () => {
		const chat = new OverlayBackedTranscript();
		applyMessages(chat, 'chat-1', 'generation-1', [entry(1, user('server'))]);
		chat.upsertOptimisticUserInput(optimisticInput());

		const pendingRow = () => chat.visibleRows.find((row) => row.id === 'optimistic:msg-1');
		expect(pendingRow()).toMatchObject({ inputStatus: 'sending' });

		chat.markOptimisticUserInputDelivered('chat-1', 'msg-1');

		expect(pendingRow()).not.toHaveProperty('inputStatus');
	});

	it('detects same-generation gaps without advancing the cursor', () => {
		const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
		const chat = new OverlayBackedTranscript();
		applyMessages(chat, 'chat-1', 'generation-1', [entry(1, user('server'))]);

		const result = applyMessages(chat, 'chat-1', 'generation-1', [entry(3, assistant('later'))]);

		expect(result).toBe('gap-detected');
		expect(chat.chatMessages.map(contentOf)).toEqual(['server']);
		expect(chat.getCursor()).toEqual({ transcriptViewId: 'generation-1', lastOrdinal: 1 });
		expect(warn).toHaveBeenCalledWith(expect.stringContaining('expected=2 received=3'));
		warn.mockRestore();
	});

	it('keeps the current transcript visible while a changed generation reloads', () => {
		const chat = new OverlayBackedTranscript();
		applyMessages(chat, 'chat-1', 'generation-1', [entry(1, user('old'))]);
		chat.appendLocalNotice('error', 'local error');

		const result = applyMessages(chat, 'chat-1', 'generation-2', [entry(1, assistant('fresh'))]);

		expect(result).toBe('view-changed');
		expect(chat.visibleRows.map(rowContentOf)).toEqual(['old', 'local error']);
		expect(chat.getCursor()).toEqual({ transcriptViewId: 'generation-1', lastOrdinal: 1 });
	});

	it('renders repeated durable user rows as distinct transcript occurrences', () => {
		const chat = new OverlayBackedTranscript();

		applyMessages(chat, 'chat-1', 'generation-1', [
			entry(1, user('once', { clientRequestId: 'req-1' })),
			entry(2, user('once', { clientRequestId: 'req-1' })),
		]);

		expect(chat.displayMessages.map(contentOf)).toEqual(['once', 'once']);
		expect(chat.getCursor()).toEqual({ transcriptViewId: 'generation-1', lastOrdinal: 2 });
	});

	it('exposes canonical durable and optimistic display row identities', () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat, 'chat-1', 'generation-1', [entry(1, user('durable'))], {
			lastOrdinal: 1,
			pageOldestOrdinal: 1,
			nextBeforeOrdinal: null,
			hasMore: false,
		});
		chat.upsertOptimisticUserInput({
			chatId: 'chat-1',
			clientMessageId: 'message-1',
			content: 'optimistic',
			createdAt: '2026-06-01T00:00:01.000Z',
			delivery: 'pending',
		});

		expect(chat.displayRows).toMatchObject([
			{ kind: 'message', id: 'generation-1:1', ordinal: 1 },
			{ kind: 'message', id: 'optimistic:message-1' },
		]);
	});

	it('fences old snapshot work and buffered rows without blanking the replacement presentation', () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat, 'chat-1', 'generation-1', [entry(1, user('Synthetic original'))], {
			lastOrdinal: 1, pageOldestOrdinal: 1, nextBeforeOrdinal: null, hasMore: false,
		});
		const before = chat.entries;
		const oldEpoch = chat.beginSnapshotLoad();
		applyMessages(chat, 'chat-1', 'generation-1', [entry(2, assistant('Synthetic buffered'))]);
		chat.invalidatePendingLoads();
		expect(chat.entries).toBe(before);
		expect(chat.isLoadingMessages).toBe(false);
		expect(chat.setFromPage('chat-1', page(), oldEpoch)).toBe('stale');
		const newEpoch = chat.beginSnapshotLoad();
		expect(chat.setFromPage('chat-1', page({
			transcriptViewId: 'generation-2', messages: [entry(1, user('Synthetic replacement'))],
		}), newEpoch)).toBe('applied');
		expect(chat.chatMessages.map(contentOf)).toEqual(['Synthetic replacement']);
	});

	it('buffers live same-generation messages while a snapshot is loading', () => {
		const chat = new OverlayBackedTranscript();
		const epoch = chat.beginSnapshotLoad();

		applyMessages(chat, 'chat-1', 'generation-1', [entry(2, assistant('live'))]);
		const result = chat.setFromPage(
			'chat-1',
			page({
				transcriptViewId: 'generation-1',
				messages: [entry(1, user('history'))],
				lastOrdinal: 1,
			}),
			epoch,
		);

		expect(result).toBe('applied');
		expect(chat.chatMessages.map(contentOf)).toEqual(['history', 'live']);
		expect(chat.getCursor()).toEqual({ transcriptViewId: 'generation-1', lastOrdinal: 2 });
	});

	it('merges a contiguous buffered suffix past a sparse snapshot ceiling', () => {
		const chat = new OverlayBackedTranscript();
		const current = assistantEntries(177, 226);
		seedTranscript(chat, 'chat-1', 'generation-1', current, {
			lastOrdinal: 226,
			pageOldestOrdinal: 177,
			nextBeforeOrdinal: 177,
			hasMore: true,
		});
		const epoch = chat.beginSnapshotLoad();

		expect(
			chat.applyMessages(
				'chat-1',
				'generation-1',
				[entry(227, user('live user')), entry(228, assistant('live assistant'))],
				227,
				229,
			),
		).toBe('applied');
		expect(
			chat.setFromPage(
				'chat-1',
				page({
					messages: current,
					lastOrdinal: 229,
					pageOldestOrdinal: 177,
					pageNewestOrdinal: 226,
					hasMore: true,
				}),
				epoch,
			),
		).toBe('applied');

		expect(
			chat.entries.slice(-2).map((message) => ({
				ordinal: message.ordinal,
				content: contentOf(message.message),
			})),
		).toEqual([
			{ ordinal: 227, content: 'live user' },
			{ ordinal: 228, content: 'live assistant' },
		]);
		expect(chat.lastOrdinal).toBe(229);
		expect(chat.loadedThroughOrdinal).toBe(229);
		expect(chat.hasLaterMessages).toBe(false);
		expect(chat.feedMutationClock.lastResponseRevisionByMessageType['assistant-message']).toBe(
			chat.feedMutationClock.lastRevisionByKind['live-append'],
		);
	});

	it('applies buffered live messages when a snapshot load fails', async () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat, 'chat-1', 'generation-1', [entry(1, assistant('existing'))], {
			lastOrdinal: 1,
			pageOldestOrdinal: 1,
			nextBeforeOrdinal: null,
			hasMore: false,
		});
		let rejectSnapshot!: (reason: Error) => void;
		vi.mocked(getChatMessages).mockReturnValueOnce(
			new Promise((_resolve, reject) => {
				rejectSnapshot = reject;
			}),
		);

		const snapshotLoad = chat.loadMessages('chat-1');
		const revisionBeforeLiveMessage = chat.feedMutationClock.dataRevision;
		expect(applyMessages(chat, 'chat-1', 'generation-1', [entry(2, assistant('live'))])).toBe(
			'applied',
		);
		rejectSnapshot(new Error('snapshot unavailable'));

		await expect(snapshotLoad).rejects.toThrow('snapshot unavailable');
		expect(chat.chatMessages.map(contentOf)).toEqual(['existing', 'live']);
		expect(chat.visibleRows.map(rowContentOf)).toEqual(['existing', 'live']);
		expect(chat.getCursor()).toEqual({ transcriptViewId: 'generation-1', lastOrdinal: 2 });
		expect(chat.feedMutationClock.lastRevisionByKind['live-append']).toBeGreaterThan(
			revisionBeforeLiveMessage,
		);
		expect(chat.feedMutationClock.lastResponseRevisionByMessageType['assistant-message']).toBe(
			chat.feedMutationClock.lastRevisionByKind['live-append'],
		);
		expect(chat.loadStatus).toBe('error');
		expect(chat.loadError).toBe('snapshot unavailable');
	});

	it('preserves buffered live messages across overlapping snapshot loads', async () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat, 'chat-1', 'generation-1', [entry(1, assistant('existing'))], {
			lastOrdinal: 1,
			pageOldestOrdinal: 1,
			nextBeforeOrdinal: null,
			hasMore: false,
		});
		let resolveFirstSnapshot!: (value: Awaited<ReturnType<typeof getChatMessages>>) => void;
		let resolveSecondSnapshot!: (value: Awaited<ReturnType<typeof getChatMessages>>) => void;
		vi.mocked(getChatMessages)
			.mockReturnValueOnce(
				new Promise((resolve) => {
					resolveFirstSnapshot = resolve;
				}),
			)
			.mockReturnValueOnce(
				new Promise((resolve) => {
					resolveSecondSnapshot = resolve;
				}),
			);

		const firstLoad = chat.loadMessages('chat-1');
		applyMessages(chat, 'chat-1', 'generation-1', [entry(2, assistant('live'))]);
		const secondLoad = chat.loadMessages('chat-1');
		resolveSecondSnapshot({
			chatId: 'chat-1',
			limit: 50,
			...page({ messages: [entry(1, assistant('existing'))], lastOrdinal: 1 }),
		});

		await expect(secondLoad).resolves.toEqual([
			expect.objectContaining({ content: 'existing' }),
			expect.objectContaining({ content: 'live' }),
		]);
		resolveFirstSnapshot({
			chatId: 'chat-1',
			limit: 50,
			...page({ messages: [entry(1, assistant('existing'))], lastOrdinal: 1 }),
		});
		await expect(firstLoad).resolves.toEqual([
			expect.objectContaining({ content: 'existing' }),
			expect.objectContaining({ content: 'live' }),
		]);
		expect(chat.getCursor()).toEqual({ transcriptViewId: 'generation-1', lastOrdinal: 2 });
	});

	it.each([
		{ settled: 'empty', expected: 'empty' },
		{ settled: 'loaded', expected: 'loaded' },
		{ settled: 'error', expected: 'error' },
	] as const)('restores a settled $settled snapshot state and replays buffered commits', ({ settled, expected }) => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat, 'chat-1', 'generation-1', settled === 'empty' ? [] : [entry(1, assistant('existing'))], {
			lastOrdinal: settled === 'empty' ? 0 : 1,
			pageOldestOrdinal: settled === 'empty' ? 0 : 1,
			nextBeforeOrdinal: null,
			hasMore: false,
		});
		if (settled === 'error') {
			const failedEpoch = chat.beginSnapshotLoad();
			expect(chat.failSnapshotLoad('chat-1', failedEpoch, 'settled failure', true)).toBe(true);
		}
		const epoch = chat.beginSnapshotLoad();
		if (settled === 'empty') {
			expect(applyMessages(chat, 'chat-1', 'generation-1', [], 1, 0)).toBe('applied');
		} else {
			expect(applyMessages(chat, 'chat-1', 'generation-1', [entry(2, assistant('live'))])).toBe('applied');
		}

		chat.abortSnapshotLoad(epoch);

		expect(chat.loadStatus).toBe(expected);
		expect(chat.loadError).toBe(settled === 'error' ? 'settled failure' : null);
		expect(chat.entries.map(entry => entry.ordinal)).toEqual(settled === 'empty' ? [] : [1, 2]);
		expect(chat.transcriptCache.readAppliedCursor('chat-1')?.stale).toBe(false);
	});

	it('transfers buffered commits through chained snapshot attempts without replacing their settled state', () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat, 'chat-1', 'generation-1', [entry(1, assistant('existing'))], {
			lastOrdinal: 1, pageOldestOrdinal: 1, nextBeforeOrdinal: null, hasMore: false,
		});
		const firstEpoch = chat.beginSnapshotLoad();
		applyMessages(chat, 'chat-1', 'generation-1', [entry(2, assistant('first buffered'))]);
		const secondEpoch = chat.beginSnapshotLoad();
		applyMessages(chat, 'chat-1', 'generation-1', [entry(3, assistant('second buffered'))]);

		chat.abortSnapshotLoad(firstEpoch);
		expect(chat.loadStatus).toBe('loading');
		expect(chat.entries.map(entry => entry.ordinal)).toEqual([1]);
		chat.abortSnapshotLoad(secondEpoch);

		expect(chat.loadStatus).toBe('loaded');
		expect(chat.loadError).toBeNull();
		expect(chat.entries.map(entry => entry.ordinal)).toEqual([1, 2, 3]);
	});

	it('marks an aborted buffered replacement view stale without applying it to the current view', () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat, 'chat-1', 'generation-1', [entry(1, assistant('current'))], {
			lastOrdinal: 1, pageOldestOrdinal: 1, nextBeforeOrdinal: null, hasMore: false,
		});
		const epoch = chat.beginSnapshotLoad();
		applyMessages(chat, 'chat-1', 'generation-2', [entry(1, assistant('replacement'))]);

		chat.abortSnapshotLoad(epoch);

		expect(chat.loadStatus).toBe('loaded');
		expect(chat.transcriptViewId).toBe('generation-1');
		expect(chat.chatMessages.map(contentOf)).toEqual(['current']);
		expect(chat.transcriptCache.readAppliedCursor('chat-1')?.stale).toBe(true);
	});

	it('preserves a detached window and its reading target when abort replays later commits', () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat, 'chat-1', 'generation-1', assistantEntries(1, 2), {
			lastOrdinal: 4, pageOldestOrdinal: 1, pageNewestOrdinal: 2, nextBeforeOrdinal: null, hasMore: false,
		});
		chat.transcriptCache.replace('chat-1', 'generation-1', assistantEntries(1, 4), 4, null);
		chat.isUserScrolledUp = true;
		const epoch = chat.beginSnapshotLoad();
		applyMessages(chat, 'chat-1', 'generation-1', [entry(5, assistant('later live'))]);

		chat.abortSnapshotLoad(epoch);

		expect(chat.entries.map(entry => entry.ordinal)).toEqual([1, 2]);
		expect(chat.loadedThroughOrdinal).toBe(2);
		expect(chat.lastOrdinal).toBe(5);
		expect(chat.hasLaterMessages).toBe(true);
		expect(chat.loadStatus).toBe('loaded');
		expect(chat.suspendForParking()).toBe(true);
		expect(chat.entries.map(entry => entry.ordinal)).toEqual([1, 2]);
	});

	it('preserves an initial live commit when an unbound first load aborts and its replacement fails', async () => {
		const chat = new OverlayBackedTranscript();
		chat.activeChatId = 'chat-1';
		let reads = 0;
		vi.mocked(getChatMessages).mockImplementation((_request, options) => {
			reads += 1;
			if (reads > 1) return Promise.reject(new Error('replacement failed'));
			return new Promise<never>((_resolve, reject) => {
				const signal = options?.signal;
				if (!signal) {
					reject(new Error('Expected an attempt signal'));
					return;
				}
				signal.addEventListener('abort', () => reject(signal.reason), { once: true });
			});
		});
		const controller = new AbortController();
		const first = chat.loadMessages('chat-1', { signal: controller.signal });
		applyMessages(chat, 'chat-1', 'view-1', [entry(1, assistant('initial live'))]);

		controller.abort();
		await expect(first).rejects.toMatchObject({ name: 'AbortError' });
		expect(chat.entries.map(entry => entry.ordinal)).toEqual([1]);
		await expect(chat.loadMessages('chat-1')).rejects.toThrow('replacement failed');

		expect(chat.entries.map(entry => entry.ordinal)).toEqual([1]);
		expect(chat.chatMessages.map(contentOf)).toEqual(['initial live']);
		expect(chat.transcriptCache.readAppliedCursor('chat-1')).toMatchObject({
			transcriptViewId: 'view-1',
			lastOrdinal: 1,
		});
	});

	it('drops only the mismatched buffered view on an unbound panel without staling the fresh cache', () => {
		const chat = new OverlayBackedTranscript();
		chat.activeChatId = 'chat-1';
		const epoch = chat.beginSnapshotLoad();
		applyMessages(chat, 'chat-1', 'view-a', [entry(1, assistant('superseded live'))]);
		chat.transcriptCache.replace('chat-1', 'view-b', [entry(1, assistant('fresh cache'))], 1, null);

		chat.abortSnapshotLoad(epoch);

		expect(chat.entries).toEqual([]);
		expect(chat.transcriptCache.readAppliedCursor('chat-1')).toMatchObject({
			transcriptViewId: 'view-b',
			lastOrdinal: 1,
			stale: false,
		});
		expect(chat.chatMessages.map(contentOf)).not.toContain('superseded live');
	});

	it('publishes a cached-install error after its local epoch advanced', async () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat, 'chat-1', 'view-a', [entry(1, assistant('existing'))], {
			lastOrdinal: 1, pageOldestOrdinal: 1, nextBeforeOrdinal: null, hasMore: false,
		});
		const originalSetFromPage = chat.setFromPage.bind(chat);
		const install = vi.spyOn(chat, 'setFromPage').mockImplementationOnce((...args) => {
			originalSetFromPage(...args);
			throw new Error('cached install failed');
		});
		const held = Promise.withResolvers<Awaited<ReturnType<typeof getChatMessages>>>();
		vi.mocked(getChatMessages).mockReturnValueOnce(held.promise);
		try {
			const load = chat.loadMessages('chat-1');
			chat.transcriptCache.replace('chat-1', 'view-b', [entry(1, assistant('cached replacement'))], 1, null);
			held.resolve({
				chatId: 'chat-1',
				limit: 50,
				...page({
					transcriptViewId: 'view-a',
					messages: [entry(1, assistant('old response'))],
				}),
			});

			await expect(load).rejects.toThrow('cached install failed');
			expect(chat.isLoadingMessages).toBe(false);
			expect(chat.loadStatus).toBe('error');
			expect(chat.loadError).toBe('cached install failed');
		} finally {
			install.mockRestore();
		}
	});

	it('cleans up loading when the cached-install epoch callback throws', () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat, 'chat-1', 'view-a', [entry(1, assistant('existing'))], {
			lastOrdinal: 1, pageOldestOrdinal: 1, nextBeforeOrdinal: null, hasMore: false,
		});

		expect(() => chat.installCachedSnapshot('chat-1', () => {
			throw new Error('epoch callback failed');
		})).toThrow('epoch callback failed');
		expect(chat.isLoadingMessages).toBe(false);
		expect(chat.loadStatus).toBe('loaded');
		expect(chat.loadError).toBeNull();
	});

	it('replays only the fresh cache view from mixed batches on an unbound panel', () => {
		const chat = new OverlayBackedTranscript();
		chat.activeChatId = 'chat-1';
		const epoch = chat.beginSnapshotLoad();
		applyMessages(chat, 'chat-1', 'view-a', [entry(1, assistant('old live'))]);
		applyMessages(chat, 'chat-1', 'view-b', [entry(1, assistant('fresh live'))]);
		chat.transcriptCache.replace('chat-1', 'view-b', [entry(1, assistant('fresh live'))], 1, null);

		chat.abortSnapshotLoad(epoch);

		expect(chat.transcriptViewId).toBe('view-b');
		expect(chat.chatMessages.map(contentOf)).toEqual(['fresh live']);
		expect(chat.transcriptCache.readAppliedCursor('chat-1')?.stale).toBe(false);
	});

	it('restores a non-clearable settled error before regrouping', () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat, 'chat-1', 'generation-1', [entry(1, assistant('existing'))], {
			lastOrdinal: 1, pageOldestOrdinal: 1, nextBeforeOrdinal: null, hasMore: false,
		});
		const epoch = chat.beginSnapshotLoad();
		chat.failSnapshotLoad('chat-1', epoch, 'Malformed history', false);
		chat.beginSnapshotLoad();

		chat.regroup('chat-1', true);

		expect(chat.loadStatus).toBe('error');
		expect(chat.loadError).toBe('Malformed history');
	});

	it('preserves fresh-view rows through a view-changed retry and abort', () => {
		const chat = new OverlayBackedTranscript();
		chat.activeChatId = 'chat-1';
		const epoch = chat.beginSnapshotLoad();
		applyMessages(chat, 'chat-1', 'view-a', [entry(1, assistant('old view'))]);
		chat.transcriptCache.replace('chat-1', 'view-b', [entry(1, assistant('new view one'))], 1, null);
		applyMessages(chat, 'chat-1', 'view-b', [
			entry(1, assistant('new view one')),
			entry(2, assistant('new view two')),
		]);
		const retryPage = page({
			transcriptViewId: 'view-b',
			messages: [entry(1, assistant('new view one')), entry(2, assistant('new view two'))],
			lastOrdinal: 2,
			pageNewestOrdinal: 2,
		});

		expect(chat.setFromPage('chat-1', retryPage, epoch)).toBe('view-changed');
		chat.abortSnapshotLoad(epoch);
		const retryEpoch = chat.beginSnapshotLoad();
		chat.abortSnapshotLoad(retryEpoch);

		expect(chat.transcriptViewId).toBe('view-b');
		expect(chat.chatMessages.map(contentOf)).toEqual(['new view one', 'new view two']);
		expect(chat.transcriptCache.readAppliedCursor('chat-1')?.stale).toBe(false);
	});

	it('restores a prior error when recovered-message observation throws during cached install', () => {
		let throwOnRecovered = false;
		const chat = new OverlayBackedTranscript(undefined, {
			onRecoveredMessages: () => {
				if (throwOnRecovered) throw new Error('recovered observation failed');
			},
		});
		seedTranscript(chat, 'chat-1', 'view-a', [entry(1, assistant('existing'))], {
			lastOrdinal: 1, pageOldestOrdinal: 1, nextBeforeOrdinal: null, hasMore: false,
		});
		const epoch = chat.beginSnapshotLoad();
		chat.failSnapshotLoad('chat-1', epoch, 'prior error', true);
		throwOnRecovered = true;

		expect(() => chat.installCachedSnapshot('chat-1')).toThrow('recovered observation failed');
		expect(chat.isLoadingMessages).toBe(false);
		expect(chat.loadStatus).toBe('error');
		expect(chat.loadError).toBe('prior error');
	});

	it('disarms replayed batches after a direct gap result', () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat, 'chat-1', 'generation-1', [entry(1, assistant('existing'))], {
			lastOrdinal: 1, pageOldestOrdinal: 1, nextBeforeOrdinal: null, hasMore: false,
		});
		const epoch = chat.beginSnapshotLoad();
		applyMessages(chat, 'chat-1', 'generation-1', [entry(5, assistant('gap'))]);

		expect(chat.setFromPage('chat-1', page({ messages: [entry(1, assistant('existing'))] }), epoch)).toBe('gap-detected');
		expect(chat.isLoadingMessages).toBe(false);
		expect(applyMessages(chat, 'chat-1', 'generation-1', [entry(2, assistant('next live'))])).toBe('applied');
		expect(chat.chatMessages.map(contentOf)).toEqual(['existing', 'next live']);
	});

	it('restores a prior non-clearable error after a buffered gap and aborted retry', () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat, 'chat-1', 'generation-1', [entry(1, assistant('existing'))], {
			lastOrdinal: 1, pageOldestOrdinal: 1, nextBeforeOrdinal: null, hasMore: false,
		});
		const failure = chat.beginSnapshotLoad();
		chat.failSnapshotLoad('chat-1', failure, 'prior non-clearable error', false);
		const epoch = chat.beginSnapshotLoad();
		applyMessages(chat, 'chat-1', 'generation-1', [entry(5, assistant('gap'))]);

		expect(chat.setFromPage('chat-1', page({ messages: [entry(1, assistant('existing'))] }), epoch)).toBe('gap-detected');
		const retryEpoch = chat.beginSnapshotLoad();
		chat.abortSnapshotLoad(retryEpoch);

		expect(chat.loadStatus).toBe('error');
		expect(chat.loadError).toBe('prior non-clearable error');
		expect(chat.captureReconnectReplayError()).toBeNull();
		expect(applyMessages(chat, 'chat-1', 'generation-1', [entry(2, assistant('next live'))])).toBe('applied');
		expect(chat.chatMessages.map(contentOf)).toEqual(['existing', 'next live']);
	});

	it('publishes cursor-ahead retry exhaustion exactly once', async () => {
		const chat = new OverlayBackedTranscript(undefined, {
			combineMessages: true,
			recoverTranscript: vi.fn(async () => undefined),
		});
		chat.activeChatId = 'chat-1';
		const failure = vi.spyOn(chat, 'failSnapshotLoad');
		vi.mocked(getCombinedChatMessages).mockRejectedValue(
			new ApiError(409, 'Cursor ahead', 'TRANSCRIPT_CURSOR_AHEAD'),
		);

		await expect(chat.loadMessages('chat-1')).rejects.toThrow('Chat generation changed while loading messages');
		expect(failure).toHaveBeenCalledOnce();
		expect(chat.loadStatus).toBe('error');
		expect(chat.loadError).toBe('Chat generation changed while loading messages');
	});

	it('resolves a superseded plain stale-view response instead of rejecting it', async () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat, 'chat-1', 'generation-1', [entry(1, assistant('existing'))], {
			lastOrdinal: 1, pageOldestOrdinal: 1, nextBeforeOrdinal: null, hasMore: false,
		});
		const held = Promise.withResolvers<Awaited<ReturnType<typeof getChatMessages>>>();
		vi.mocked(getChatMessages)
			.mockReturnValueOnce(held.promise)
			.mockResolvedValueOnce({
				chatId: 'chat-1',
				limit: 50,
				...page({ transcriptViewId: 'generation-2', messages: [entry(1, assistant('current'))] }),
			});
		chat.transcriptCache.markStale('chat-1');
		const load = chat.loadMessages('chat-1');
		const successor = chat.loadMessages('chat-1');
		held.reject(new ApiError(409, 'Stale view', 'STALE_TRANSCRIPT_VIEW'));

		await expect(successor).resolves.toEqual([expect.objectContaining({ content: 'current' })]);
		await expect(load).resolves.toEqual([expect.objectContaining({ content: 'current' })]);
		expect(chat.loadStatus).toBe('loaded');
		expect(chat.loadError).toBeNull();
	});

	it('fences a stale plain-read failure after snapshot-read invalidation', async () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat, 'chat-1', 'generation-1', [entry(1, assistant('existing'))], {
			lastOrdinal: 1, pageOldestOrdinal: 1, nextBeforeOrdinal: null, hasMore: false,
		});
		const held = Promise.withResolvers<Awaited<ReturnType<typeof getChatMessages>>>();
		vi.mocked(getChatMessages).mockReturnValueOnce(held.promise);
		const load = chat.loadMessages('chat-1');

		chat.transcriptCache.invalidateSnapshotReads('chat-1');
		held.reject(new Error('stale plain read failed'));
		await expect(load).rejects.toThrow('stale plain read failed');

		expect(chat.loadStatus).toBe('loaded');
		expect(chat.loadError).toBeNull();
	});

	it.each([false, true])('aborts an in-flight snapshot read without publishing an error (combined: %s)', async combined => {
		const chat = new OverlayBackedTranscript();
		chat.combineMessages = combined;
		seedTranscript(chat, 'chat-1', 'generation-1', [entry(1, assistant('existing'))], {
			lastOrdinal: 1, pageOldestOrdinal: 1, nextBeforeOrdinal: null, hasMore: false,
		});
		const hold = (signal: AbortSignal | undefined) => new Promise<never>((_resolve, reject) => {
			if (!signal) {
				reject(new Error('Expected an attempt signal'));
				return;
			}
			signal.addEventListener('abort', () => reject(signal.reason), { once: true });
		});
		if (combined) {
			vi.mocked(getCombinedChatMessages).mockImplementation((_request, options) => hold(options?.signal ?? undefined));
		} else {
			vi.mocked(getChatMessages).mockImplementation((_request, options) => hold(options?.signal ?? undefined));
		}
		const controller = new AbortController();
		const load = chat.loadMessages('chat-1', { signal: controller.signal });

		controller.abort();
		await expect(load).rejects.toMatchObject({ name: 'AbortError' });

		const read = combined ? getCombinedChatMessages : getChatMessages;
		expect(read).toHaveBeenCalledWith(expect.anything(), { signal: controller.signal });
		expect(chat.loadStatus).toBe('loaded');
		expect(chat.loadError).toBeNull();
		expect(chat.chatMessages.map(contentOf)).toEqual(['existing']);
	});

	it('rejects an aborted success without installing or reporting the stale read', async () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat, 'chat-1', 'generation-1', [entry(1, assistant('existing'))], {
			lastOrdinal: 1, pageOldestOrdinal: 1, nextBeforeOrdinal: null, hasMore: false,
		});
		const held = Promise.withResolvers<Awaited<ReturnType<typeof getChatMessages>>>();
		vi.mocked(getChatMessages).mockReturnValueOnce(held.promise);
		const controller = new AbortController();
		const load = chat.loadMessages('chat-1', { signal: controller.signal });

		controller.abort();
		held.resolve({
			chatId: 'chat-1', limit: 50,
			...page({ messages: [entry(1, assistant('stale replacement'))] }),
		});
		await expect(load).rejects.toMatchObject({ name: 'AbortError' });

		expect(chat.loadStatus).toBe('loaded');
		expect(chat.loadError).toBeNull();
		expect(chat.chatMessages.map(contentOf)).toEqual(['existing']);
	});

	it.each([
		{ name: 'TimeoutError', message: 'The request timed out. Please try again.' },
		{ name: 'NetworkError', message: 'The connection was interrupted. Please try again.' },
	])('formats a $name snapshot failure for the transcript banner', async ({ name, message }) => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat, 'chat-1', 'generation-1', [entry(1, assistant('existing'))], {
			lastOrdinal: 1, pageOldestOrdinal: 1, nextBeforeOrdinal: null, hasMore: false,
		});
		vi.mocked(getChatMessages).mockRejectedValueOnce(new DOMException('raw browser failure', name));

		await expect(chat.loadMessages('chat-1')).rejects.toMatchObject({ name });

		expect(chat.loadStatus).toBe('error');
		expect(chat.loadError).toBe(message);
	});

	it('clears only the matching continuous reconnect replay error', () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat, 'chat-1', 'generation-1', [entry(1, assistant('existing'))], {
			lastOrdinal: 1, pageOldestOrdinal: 1, nextBeforeOrdinal: null, hasMore: false,
		});
		const failedEpoch = chat.beginSnapshotLoad();
		chat.failSnapshotLoad('chat-1', failedEpoch, 'transient failure', true);
		const clearError = chat.captureReconnectReplayError();
		if (!clearError) throw new Error('Expected a replay-clearable error');

		expect(chat.clearReconnectReplayError('other-view', 0)).toBe(false);
		chat.historyState = {
			kind: 'degraded',
			errorCode: 'CARRYOVER_NOT_IMPORTED',
			retryable: false,
		};
		expect(clearError()).toBe(false);
		chat.historyState = { kind: 'complete' };
		chat.transcriptCache.markStale('chat-1');
		expect(clearError()).toBe(false);
		chat.transcriptCache.markValidated('chat-1');
		expect(clearError()).toBe(true);
		expect(chat.loadStatus).toBe('loaded');
		expect(chat.loadError).toBeNull();
		expect(clearError()).toBe(false);

		const nextFailure = chat.beginSnapshotLoad();
		chat.failSnapshotLoad('chat-1', nextFailure, 'newer failure', true);
		expect(clearError()).toBe(false);
		expect(chat.loadError).toBe('newer failure');
		const clearNewerError = chat.captureReconnectReplayError();
		if (!clearNewerError) throw new Error('Expected a newer replay-clearable error');
		chat.loadedThroughOrdinal = chat.lastOrdinal - 1;
		chat.hasLaterMessages = true;
		expect(clearNewerError()).toBe(false);
		expect(chat.loadError).toBe('newer failure');
	});

	it('restores an empty status after a fenced replay error clear and does not clear while loading', () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat, 'chat-1', 'generation-1', [], {
			lastOrdinal: 0, pageOldestOrdinal: 0, nextBeforeOrdinal: null, hasMore: false,
		});
		const failedEpoch = chat.beginSnapshotLoad();
		chat.failSnapshotLoad('chat-1', failedEpoch, 'transient failure', true);
		const clearError = chat.captureReconnectReplayError();
		if (!clearError) throw new Error('Expected a replay-clearable error');
		const loadingEpoch = chat.beginSnapshotLoad();

		expect(clearError()).toBe(false);
		chat.abortSnapshotLoad(loadingEpoch);
		expect(chat.loadStatus).toBe('error');
		expect(clearError()).toBe(true);
		expect(chat.loadStatus).toBe('empty');
		expect(chat.loadError).toBeNull();
	});

	it.each([
		{ kind: 'malformed', clearable: false },
		{ kind: 'timeout', clearable: true },
	] as const)('classifies a $kind snapshot error for replay recovery', async ({ kind, clearable }) => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat, 'chat-1', 'generation-1', [entry(1, assistant('existing'))], {
			lastOrdinal: 1, pageOldestOrdinal: 1, nextBeforeOrdinal: null, hasMore: false,
		});
		if (kind === 'malformed') {
			vi.mocked(getChatMessages).mockResolvedValueOnce({
				chatId: 'chat-1',
				limit: 50,
				...page({
					messages: [entry(2, assistant('newer')), entry(1, assistant('older'))],
					lastOrdinal: 2,
					pageOldestOrdinal: 2,
					pageNewestOrdinal: 2,
				}),
			});
		} else {
			vi.mocked(getChatMessages).mockRejectedValueOnce(new DOMException('raw', 'TimeoutError'));
		}

		await expect(chat.loadMessages('chat-1')).rejects.toBeDefined();
		const clearError = chat.captureReconnectReplayError();
		expect(clearError !== null).toBe(clearable);
		expect(clearError?.() ?? false).toBe(clearable);
		expect(chat.loadStatus === 'error').toBe(!clearable);
	});

	it('clears loading state when switching away from an active snapshot load', async () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat, 'chat-1', 'generation-1', [entry(1, assistant('existing'))], {
			lastOrdinal: 1,
			pageOldestOrdinal: 1,
			nextBeforeOrdinal: null,
			hasMore: false,
		});
		let resolveSnapshot!: (value: Awaited<ReturnType<typeof getChatMessages>>) => void;
		vi.mocked(getChatMessages).mockReturnValueOnce(
			new Promise((resolve) => {
				resolveSnapshot = resolve;
			}),
		);

		const snapshotLoad = chat.loadMessages('chat-1');
		expect(chat.isLoadingMessages).toBe(true);
		chat.activateChat('chat-draft');
		expect(chat.isLoadingMessages).toBe(false);
		resolveSnapshot({
			chatId: 'chat-1',
			limit: 50,
			...page({ messages: [entry(1, assistant('existing'))], lastOrdinal: 1 }),
		});

		await snapshotLoad;
		expect(chat.activeChatId).toBe('chat-draft');
		expect(chat.loadStatus).toBe('idle');
		expect(chat.isLoadingMessages).toBe(false);
	});

	it('does not let a stale snapshot failure overwrite the active chat load state', async () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat, 'chat-1', 'generation-1', [entry(1, assistant('one'))], {
			lastOrdinal: 1,
			pageOldestOrdinal: 1,
			nextBeforeOrdinal: null,
			hasMore: false,
		});
		let rejectFirstSnapshot!: (reason: Error) => void;
		vi.mocked(getChatMessages)
			.mockReturnValueOnce(
				new Promise((_resolve, reject) => {
					rejectFirstSnapshot = reject;
				}),
			)
			.mockResolvedValueOnce({
				chatId: 'chat-2',
				limit: 50,
				...page({
					transcriptViewId: 'generation-2',
					messages: [entry(1, assistant('two'))],
				}),
			});

		const firstLoad = chat.loadMessages('chat-1');
		chat.activateChat('chat-2');
		await chat.loadMessages('chat-2');
		rejectFirstSnapshot(new Error('old chat failed'));

		await expect(firstLoad).rejects.toThrow('old chat failed');
		expect(chat.activeChatId).toBe('chat-2');
		expect(chat.chatMessages.map(contentOf)).toEqual(['two']);
		expect(chat.loadStatus).toBe('loaded');
		expect(chat.loadError).toBeNull();
	});

	it.each(Array.from({ length: 11 }, (_, offset) => offset))('keeps successor ownership across attempt offset %i', async offset => {
		for (const outcome of ['success', 'failure'] as const) {
			const chat = new OverlayBackedTranscript();
			seedTranscript(chat, 'chat-1', 'generation-1', [entry(1, assistant('existing'))], {
				lastOrdinal: 1, pageOldestOrdinal: 1, nextBeforeOrdinal: null, hasMore: false,
			});
			let calls = 0;
			let successorStarted = false;
			let successor: Promise<ChatMessage[]> | undefined;
			vi.mocked(getChatMessages).mockReset();
			vi.mocked(getChatMessages).mockImplementation(async () => {
				calls += 1;
				if (calls === 1) {
					afterMicrotasks(offset, () => {
						successorStarted = true;
						successor = chat.loadMessages('chat-1');
					});
					throw new ApiError(409, 'Stale view', 'STALE_TRANSCRIPT_VIEW');
				}
				if (!successorStarted) {
					return {
						chatId: 'chat-1',
						limit: 50,
						...page({ messages: [entry(1, assistant('old retry'))] }),
					};
				}
				if (outcome === 'failure') throw new Error('successor failed');
				return {
					chatId: 'chat-1',
					limit: 50,
					...page({ messages: [entry(1, assistant('successor'))] }),
				};
			});

			const first = chat.loadMessages('chat-1');
			await expect(first).resolves.toBeDefined();
			expect(successor).toBeDefined();
			await (outcome === 'success'
				? expect(successor).resolves.toBeDefined()
				: expect(successor).rejects.toThrow('successor failed'));

			expect(calls).toBeLessThanOrEqual(3);
			expect(chat.loadStatus).toBe(outcome === 'success' ? 'loaded' : 'error');
			expect(chat.loadError).toBe(outcome === 'success' ? null : 'successor failed');
		}
	});

	it('surfaces buffered same-generation gaps during snapshot load', () => {
		const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
		const chat = new OverlayBackedTranscript();
		const epoch = chat.beginSnapshotLoad();

		applyMessages(chat, 'chat-1', 'generation-1', [entry(5, assistant('later'))]);
		const result = chat.setFromPage(
			'chat-1',
			page({
				transcriptViewId: 'generation-1',
				messages: [entry(1, user('one')), entry(2, assistant('two')), entry(3, assistant('three'))],
				lastOrdinal: 3,
			}),
			epoch,
		);

		expect(result).toBe('gap-detected');
		expect(chat.chatMessages.map(contentOf)).toEqual(['one', 'two', 'three']);
		expect(chat.getCursor()).toEqual({ transcriptViewId: 'generation-1', lastOrdinal: 3 });
		warn.mockRestore();
	});

	it('does not install a stale snapshot when buffered messages indicate a new generation', () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat, 'chat-1', 'current-generation', [entry(1, assistant('current'))], {
			lastOrdinal: 1,
			pageOldestOrdinal: 1,
			nextBeforeOrdinal: null,
			hasMore: false,
		});
		const epoch = chat.beginSnapshotLoad();

		applyMessages(chat, 'chat-1', 'new-generation', [entry(1, assistant('new live'))]);
		const result = chat.setFromPage(
			'chat-1',
			page({
				transcriptViewId: 'old-generation',
				messages: [entry(1, user('old page'))],
				lastOrdinal: 1,
			}),
			epoch,
		);

		expect(result).toBe('view-changed');
		expect(chat.chatMessages.map(contentOf)).toEqual(['current']);
		expect(chat.getCursor()).toEqual({ transcriptViewId: 'current-generation', lastOrdinal: 1 });
	});

	it.each(['initial', 'latest'] as const)(
		'preserves snapshot reload ownership when %s navigation races a generation change',
		async (target) => {
			const chat = new OverlayBackedTranscript();
			seedTranscript(chat, 'chat-1', 'generation-1', [entry(1, assistant('current'))], {
				lastOrdinal: 1,
				pageOldestOrdinal: 1,
				nextBeforeOrdinal: null,
				hasMore: false,
			});
			let resolveOldSnapshot!: (value: Awaited<ReturnType<typeof getChatMessages>>) => void;
			let resolveNewSnapshot!: (value: Awaited<ReturnType<typeof getChatMessages>>) => void;
			vi.mocked(getChatMessages)
				.mockReturnValueOnce(
					new Promise((resolve) => {
						resolveOldSnapshot = resolve;
					}),
				)
				.mockReturnValueOnce(
					new Promise((resolve) => {
						resolveNewSnapshot = resolve;
					}),
				);

			const snapshotLoad = chat.loadMessages('chat-1');
			expect(getChatMessages).toHaveBeenCalledOnce();
			expect(applyMessages(chat, 'chat-1', 'generation-2', [entry(1, assistant('new live'))])).toBe(
				'applied',
			);

			await expect(chat.navigateToWindow('chat-1', target)).resolves.toBe('invalidated');
			expect(getChatMessages).toHaveBeenCalledOnce();

			resolveOldSnapshot({
				chatId: 'chat-1',
				limit: 50,
				...page({
					transcriptViewId: 'generation-1',
					messages: [entry(1, assistant('old snapshot'))],
					lastOrdinal: 1,
				}),
			});
			await vi.waitFor(() => expect(getChatMessages).toHaveBeenCalledTimes(2));
			resolveNewSnapshot({
				chatId: 'chat-1',
				limit: 50,
				...page({
					transcriptViewId: 'generation-2',
					messages: [entry(1, assistant('new snapshot'))],
					lastOrdinal: 1,
				}),
			});

			await expect(snapshotLoad).resolves.toEqual([
				expect.objectContaining({ content: 'new snapshot' }),
			]);
			expect(chat.chatMessages.map(contentOf)).toEqual(['new snapshot']);
			expect(chat.getCursor()).toEqual({ transcriptViewId: 'generation-2', lastOrdinal: 1 });
		},
	);

	it('keeps an optimistic row until its durable client-message echo arrives', () => {
		const chat = new OverlayBackedTranscript();
		chat.upsertOptimisticUserInput(optimisticInput());

		expect(chat.optimisticUserInputs).toEqual([optimisticInput()]);
		expect(chat.displayMessages.map(contentOf)).toEqual(['optimistic']);

		applyMessages(chat, 'chat-1', 'generation-1', [
			entry(1, user('durable', { clientMessageId: 'msg-1' })),
		]);

		expect(chat.optimisticUserInputs).toEqual([]);
		expect(chat.displayMessages.map(contentOf)).toEqual(['durable']);
	});

	it('preserves an expanded detached interval as live rows append', async () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat, 'chat-1', 'generation-1', assistantEntries(201, 400), {
			lastOrdinal: 400,
			pageOldestOrdinal: 201,
			nextBeforeOrdinal: 201,
			hasMore: true,
		});
		chat.isUserScrolledUp = true;
		vi.mocked(getChatMessages).mockResolvedValueOnce({
			chatId: 'chat-1',
			limit: 50,
			...page({
				messages: assistantEntries(151, 200, (ordinal) =>
					ordinal === 175 ? 'equal-content' : `message-${ordinal}`,
				),
				lastOrdinal: 400,
				pageOldestOrdinal: 151,
				pageNewestOrdinal: 200,
				hasMore: true,
			}),
		});
		await expect(chat.loadEarlierPage('chat-1')).resolves.toBe('loaded');
		chat.revealAllLoadedMessages();

		expect(applyMessages(
			chat,
			'chat-1',
			'generation-1',
			assistantEntries(401, 425, (ordinal) =>
				ordinal === 425 ? 'equal-content' : `message-${ordinal}`,
			),
		)).toBe('applied');
		expect(applyMessages(
			chat,
			'chat-1',
			'generation-1',
			assistantEntries(426, 427),
		)).toBe('applied');

		expect(chat.entries.map((message) => message.ordinal)).toEqual(
			Array.from({ length: 277 }, (_, index) => index + 151),
		);
		expect(chat.entries.filter((message) => contentOf(message.message) === 'equal-content'))
			.toEqual([
				expect.objectContaining({ ordinal: 175 }),
				expect.objectContaining({ ordinal: 425 }),
			]);
		expect(chat.visibleRows).toHaveLength(277);
		expect(chat.visibleRows[0]).toMatchObject({ id: 'generation-1:151', ordinal: 151 });
		expect(chat.visibleRows.at(-1)).toMatchObject({ id: 'generation-1:427', ordinal: 427 });
		expect(chat.getCursor()).toEqual({ transcriptViewId: 'generation-1', lastOrdinal: 427 });
	});

	it('preserves an expanded detached prefix when a same-view snapshot overlaps it', async () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat, 'chat-1', 'generation-1', assistantEntries(201, 400), {
			lastOrdinal: 400,
			pageOldestOrdinal: 201,
			nextBeforeOrdinal: 201,
			hasMore: true,
		});
		chat.isUserScrolledUp = true;
		vi.mocked(getChatMessages).mockResolvedValueOnce({
			chatId: 'chat-1',
			limit: 50,
			...page({
				messages: assistantEntries(151, 200),
				lastOrdinal: 400,
				pageOldestOrdinal: 151,
				pageNewestOrdinal: 200,
				hasMore: true,
			}),
		});
		await expect(chat.loadEarlierPage('chat-1')).resolves.toBe('loaded');
		chat.revealAllLoadedMessages();

		const snapshotEpoch = chat.beginSnapshotLoad();
		expect(chat.setFromPage(
			'chat-1',
			page({
				transcriptViewId: 'generation-1',
				messages: assistantEntries(301, 500),
				lastOrdinal: 500,
				pageOldestOrdinal: 301,
				pageNewestOrdinal: 500,
				hasMore: true,
			}),
			snapshotEpoch,
		)).toBe('applied');

		expect(chat.entries.map((message) => message.ordinal)).toEqual(
			Array.from({ length: 350 }, (_, index) => index + 151),
		);
		expect(chat.visibleRows).toHaveLength(350);
		expect(chat.visibleRows[0]).toMatchObject({ id: 'generation-1:151', ordinal: 151 });
		expect(chat.visibleRows.at(-1)).toMatchObject({ id: 'generation-1:500', ordinal: 500 });
		expect(chat.getCursor()).toEqual({ transcriptViewId: 'generation-1', lastOrdinal: 500 });
	});

	it.each([
		{
			name: 'contained',
			current: [101, 200] as const,
			snapshot: [151, 200] as const,
			expected: [101, 200] as const,
			expectedLoadedThrough: 200,
			hasLaterMessages: false,
		},
		{
			name: 'earlier-extending',
			current: [201, 300] as const,
			snapshot: [101, 300] as const,
			expected: [101, 300] as const,
			expectedLoadedThrough: 300,
			hasLaterMessages: false,
		},
		{
			name: 'later-overlapping',
			current: [101, 300] as const,
			snapshot: [251, 350] as const,
			expected: [101, 350] as const,
			expectedLoadedThrough: 350,
			hasLaterMessages: false,
		},
		{
			name: 'later-touching',
			current: [101, 200] as const,
			snapshot: [201, 250] as const,
			expected: [101, 250] as const,
			expectedLoadedThrough: 250,
			hasLaterMessages: false,
		},
		{
			name: 'later-disjoint',
			current: [101, 200] as const,
			snapshot: [251, 300] as const,
			expected: [101, 200] as const,
			expectedLoadedThrough: 200,
			hasLaterMessages: true,
		},
	])(
		'preserves immutable ordinal occurrences across a $name same-view snapshot',
		({ current, snapshot, expected, expectedLoadedThrough, hasLaterMessages }) => {
			const chat = new OverlayBackedTranscript();
			seedTranscript(chat,
				'chat-1',
				'generation-1',
				assistantEntries(current[0], current[1], (ordinal) => `current-${ordinal}`),
				{
					lastOrdinal: current[1],
					pageOldestOrdinal: current[0],
					nextBeforeOrdinal: current[0] > 1 ? current[0] : null,
					hasMore: current[0] > 1,
				},
			);

			const snapshotEpoch = chat.beginSnapshotLoad();
			expect(chat.setFromPage(
				'chat-1',
				page({
					transcriptViewId: 'generation-1',
					messages: assistantEntries(
						snapshot[0],
						snapshot[1],
						(ordinal) => `snapshot-${ordinal}`,
					),
					lastOrdinal: snapshot[1],
					pageOldestOrdinal: snapshot[0],
					pageNewestOrdinal: snapshot[1],
					hasMore: snapshot[0] > 1,
				}),
				snapshotEpoch,
			)).toBe('applied');

			const expectedOrdinals = Array.from(
				{ length: expected[1] - expected[0] + 1 },
				(_, index) => expected[0] + index,
			);
			expect(chat.entries.map((message) => message.ordinal)).toEqual(expectedOrdinals);
			expect(chat.entries.map((message) => contentOf(message.message))).toEqual(
				expectedOrdinals.map((ordinal) => (
					ordinal >= current[0] && ordinal <= current[1]
						? `current-${ordinal}`
						: `snapshot-${ordinal}`
				)),
			);
			expect(chat.loadedThroughOrdinal).toBe(expectedLoadedThrough);
			expect(chat.hasLaterMessages).toBe(hasLaterMessages);
		},
	);

	it('merges an expanded prefix, overlapping snapshot, and buffered live suffix by ordinal', async () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat, 'chat-1', 'generation-1', assistantEntries(201, 400), {
			lastOrdinal: 400,
			pageOldestOrdinal: 201,
			nextBeforeOrdinal: 201,
			hasMore: true,
		});
		chat.isUserScrolledUp = true;
		vi.mocked(getChatMessages).mockResolvedValueOnce({
			chatId: 'chat-1',
			limit: 50,
			...page({
				messages: assistantEntries(151, 200, (ordinal) =>
					ordinal === 175 ? 'repeated-across-snapshot' : `message-${ordinal}`,
				),
				lastOrdinal: 400,
				pageOldestOrdinal: 151,
				pageNewestOrdinal: 200,
				hasMore: true,
			}),
		});
		await expect(chat.loadEarlierPage('chat-1')).resolves.toBe('loaded');
		chat.revealAllLoadedMessages();

		const snapshotEpoch = chat.beginSnapshotLoad();
		expect(applyMessages(
			chat,
			'chat-1',
			'generation-1',
			assistantEntries(501, 502, (ordinal) =>
				ordinal === 501 ? 'repeated-across-snapshot' : `message-${ordinal}`,
			),
		)).toBe('applied');
		expect(chat.setFromPage(
			'chat-1',
			page({
				transcriptViewId: 'generation-1',
				messages: assistantEntries(301, 500),
				lastOrdinal: 500,
				pageOldestOrdinal: 301,
				pageNewestOrdinal: 500,
				hasMore: true,
			}),
			snapshotEpoch,
		)).toBe('applied');

		expect(chat.entries.map((message) => message.ordinal)).toEqual(
			Array.from({ length: 352 }, (_, index) => index + 151),
		);
		expect(chat.entries.filter(
			(message) => contentOf(message.message) === 'repeated-across-snapshot',
		)).toEqual([
			expect.objectContaining({ ordinal: 175 }),
			expect.objectContaining({ ordinal: 501 }),
		]);
		expect(chat.visibleRows).toHaveLength(352);
		expect(chat.getCursor()).toEqual({ transcriptViewId: 'generation-1', lastOrdinal: 502 });
	});

	it('continues earlier paging from the retained prefix after a same-view snapshot', async () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat, 'chat-1', 'generation-1', assistantEntries(201, 400), {
			lastOrdinal: 400,
			pageOldestOrdinal: 201,
			nextBeforeOrdinal: 201,
			hasMore: true,
		});
		chat.isUserScrolledUp = true;
		vi.mocked(getChatMessages)
			.mockResolvedValueOnce({
				chatId: 'chat-1',
				limit: 50,
				...page({
					messages: assistantEntries(151, 200, (ordinal) =>
						ordinal === 175 ? 'same-text-different-ordinal' : `message-${ordinal}`,
					),
					lastOrdinal: 400,
					pageOldestOrdinal: 151,
					pageNewestOrdinal: 200,
					hasMore: true,
				}),
			})
			.mockResolvedValueOnce({
				chatId: 'chat-1',
				limit: 50,
				...page({
					messages: assistantEntries(101, 150, (ordinal) =>
						ordinal === 125 ? 'same-text-different-ordinal' : `message-${ordinal}`,
					),
					lastOrdinal: 500,
					pageOldestOrdinal: 101,
					pageNewestOrdinal: 150,
					hasMore: true,
				}),
			});

		await expect(chat.loadEarlierPage('chat-1')).resolves.toBe('loaded');
		chat.revealAllLoadedMessages();
		const snapshotEpoch = chat.beginSnapshotLoad();
		expect(chat.setFromPage(
			'chat-1',
			page({
				transcriptViewId: 'generation-1',
				messages: assistantEntries(301, 500),
				lastOrdinal: 500,
				pageOldestOrdinal: 301,
				pageNewestOrdinal: 500,
				hasMore: true,
			}),
			snapshotEpoch,
		)).toBe('applied');
		expect(chat.entries[0]?.ordinal).toBe(151);
		expect(chat.hasEarlierMessages).toBe(true);

		await expect(chat.loadEarlierPage('chat-1')).resolves.toBe('loaded');
		chat.revealAllLoadedMessages();
		expect(vi.mocked(getChatMessages)).toHaveBeenNthCalledWith(2, {
			chatId: 'chat-1',
			beforeOrdinal: 151,
			limit: 50,
			transcriptViewId: 'generation-1',
		});
		expect(chat.entries.map((message) => message.ordinal)).toEqual(
			Array.from({ length: 400 }, (_, index) => index + 101),
		);
		expect(chat.entries.filter(
			(message) => contentOf(message.message) === 'same-text-different-ordinal',
		)).toEqual([
			expect.objectContaining({ ordinal: 125 }),
			expect.objectContaining({ ordinal: 175 }),
		]);
		expect(chat.visibleRows[0]).toMatchObject({ id: 'generation-1:101', ordinal: 101 });
		expect(chat.visibleRows.at(-1)).toMatchObject({ id: 'generation-1:500', ordinal: 500 });
		expect(chat.getCursor()).toEqual({ transcriptViewId: 'generation-1', lastOrdinal: 500 });
	});

	it('bridges every gap between a retained interval and a disjoint same-view snapshot', async () => {
		const repeatedContent = 'same-text-different-ordinal';
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat,
			'chat-1',
			'generation-1',
			assistantEntries(101, 300, (ordinal) =>
				ordinal === 175 ? repeatedContent : `message-${ordinal}`,
			),
			{ lastOrdinal: 300, pageOldestOrdinal: 101, nextBeforeOrdinal: 101, hasMore: true },
		);
		chat.isUserScrolledUp = true;
		chat.revealAllLoadedMessages();

		const snapshotEpoch = chat.beginSnapshotLoad();
		expect(chat.setFromPage(
			'chat-1',
			page({
				transcriptViewId: 'generation-1',
				messages: assistantEntries(451, 500, (ordinal) =>
					ordinal === 475 ? repeatedContent : `message-${ordinal}`,
				),
				lastOrdinal: 500,
				pageOldestOrdinal: 451,
				pageNewestOrdinal: 500,
				hasMore: true,
			}),
			snapshotEpoch,
		)).toBe('applied');

		expect(chat.entries.map((message) => message.ordinal)).toEqual(
			Array.from({ length: 200 }, (_, index) => index + 101),
		);
		expect(chat.loadedThroughOrdinal).toBe(300);
		expect(chat.lastOrdinal).toBe(500);
		expect(chat.hasLaterMessages).toBe(true);

		const hiddenOrdinals = new Set([320, 351, 425, 477]);
		const laterPage = (firstOrdinal: number, lastOrdinal: number) =>
			assistantEntries(firstOrdinal, lastOrdinal, (ordinal) =>
				ordinal === 475 ? repeatedContent : `message-${ordinal}`,
			).filter((message) => !hiddenOrdinals.has(message.ordinal));
		const requestBoundaries: number[] = [];
		vi.mocked(getChatMessages).mockImplementation(async (request) => {
			const limit = request.limit ?? 50;
			const pageNewestOrdinal = (request.beforeOrdinal ?? 0) - 1;
			const pageFirstRawOrdinal = pageNewestOrdinal - limit + 1;
			const messages = laterPage(pageFirstRawOrdinal, pageNewestOrdinal);
			requestBoundaries.push(request.beforeOrdinal ?? 0);
			return {
				chatId: 'chat-1',
				limit,
				...page({
					messages,
					lastOrdinal: 500,
					pageOldestOrdinal: messages[0]?.ordinal ?? 0,
					pageNewestOrdinal,
					nextBeforeOrdinal: pageFirstRawOrdinal,
					hasMore: true,
				}),
			};
		});

		for (let pageIndex = 0; pageIndex < 4; pageIndex += 1) {
			await expect(chat.loadLaterPage('chat-1')).resolves.toBe('loaded');
		}

		expect(requestBoundaries[0]).toBe(351);
		expect(requestBoundaries.length).toBeGreaterThan(4);
		for (let index = 1; index < requestBoundaries.length; index += 1) {
			expect(requestBoundaries[index]).toBeGreaterThan(requestBoundaries[index - 1]!);
		}
		const expectedOrdinals = Array.from({ length: 400 }, (_, index) => index + 101)
			.filter((ordinal) => !hiddenOrdinals.has(ordinal));
		expect(chat.entries.map((message) => message.ordinal)).toEqual(expectedOrdinals);
		expect(chat.entries.filter(
			(message) => contentOf(message.message) === repeatedContent,
		)).toEqual([
			expect.objectContaining({ ordinal: 175 }),
			expect.objectContaining({ ordinal: 475 }),
		]);
		expect(chat.loadedThroughOrdinal).toBe(500);
		expect(chat.hasLaterMessages).toBe(false);
		expect(chat.getCursor()).toEqual({ transcriptViewId: 'generation-1', lastOrdinal: 500 });
	});

	it('bridges a disjoint snapshot and live rows buffered behind the retained interval', async () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat,
			'chat-1',
			'generation-1',
			assistantEntries(101, 300, (ordinal) => `retained-${ordinal}`),
			{ lastOrdinal: 300, pageOldestOrdinal: 101, nextBeforeOrdinal: 101, hasMore: true },
		);
		chat.isUserScrolledUp = true;
		chat.revealAllLoadedMessages();

		const snapshotEpoch = chat.beginSnapshotLoad();
		expect(applyMessages(
			chat,
			'chat-1',
			'generation-1',
			assistantEntries(501, 502, (ordinal) => `live-${ordinal}`),
		)).toBe('applied');
		expect(chat.setFromPage(
			'chat-1',
			page({
				transcriptViewId: 'generation-1',
				messages: assistantEntries(451, 500, (ordinal) => `snapshot-${ordinal}`),
				lastOrdinal: 500,
				pageOldestOrdinal: 451,
				pageNewestOrdinal: 500,
				hasMore: true,
			}),
			snapshotEpoch,
		)).toBe('applied');

		expect(chat.entries.map((message) => message.ordinal)).toEqual(
			Array.from({ length: 200 }, (_, index) => index + 101),
		);
		expect(chat.loadedThroughOrdinal).toBe(300);
		expect(chat.lastOrdinal).toBe(502);
		expect(chat.hasLaterMessages).toBe(true);
		expect(chat.visibleRows).toHaveLength(200);

		const laterPages = [
			[301, 350],
			[351, 400],
			[401, 450],
			[451, 500],
			[501, 502],
		] as const;
		for (const [firstOrdinal, lastOrdinal] of laterPages) {
			const limit = lastOrdinal - firstOrdinal + 1;
			vi.mocked(getChatMessages).mockResolvedValueOnce({
				chatId: 'chat-1',
				limit,
				...page({
					messages: assistantEntries(
						firstOrdinal,
						lastOrdinal,
						(ordinal) => ordinal > 500 ? `live-${ordinal}` : `page-${ordinal}`,
					),
					lastOrdinal: 502,
					pageOldestOrdinal: firstOrdinal,
					pageNewestOrdinal: lastOrdinal,
					hasMore: true,
				}),
			});
		}

		for (let pageIndex = 0; pageIndex < laterPages.length; pageIndex += 1) {
			await expect(chat.loadLaterPage('chat-1')).resolves.toBe('loaded');
		}

		for (const [index, { beforeOrdinal, limit }] of [
			{ beforeOrdinal: 351, limit: 50 },
			{ beforeOrdinal: 401, limit: 50 },
			{ beforeOrdinal: 451, limit: 50 },
			{ beforeOrdinal: 501, limit: 50 },
			{ beforeOrdinal: 503, limit: 2 },
		].entries()) {
			expect(vi.mocked(getChatMessages)).toHaveBeenNthCalledWith(index + 1, {
				chatId: 'chat-1',
				beforeOrdinal,
				limit,
				transcriptViewId: 'generation-1',
			});
		}
		expect(chat.entries.map((message) => message.ordinal)).toEqual(
			Array.from({ length: 402 }, (_, index) => index + 101),
		);
		expect(chat.entries.slice(-2).map((message) => contentOf(message.message))).toEqual([
			'live-501',
			'live-502',
		]);
		expect(chat.loadedThroughOrdinal).toBe(502);
		expect(chat.lastOrdinal).toBe(502);
		expect(chat.hasLaterMessages).toBe(false);
		expect(chat.visibleRows).toHaveLength(402);
		expect(chat.getCursor()).toEqual({ transcriptViewId: 'generation-1', lastOrdinal: 502 });
	});

	it('keeps a fresh earlier request active after a snapshot invalidates its predecessor', async () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat, 'chat-1', 'generation-1', assistantEntries(201, 400), {
			lastOrdinal: 400,
			pageOldestOrdinal: 201,
			nextBeforeOrdinal: 201,
			hasMore: true,
		});
		let resolveStalePage!: (value: Awaited<ReturnType<typeof getChatMessages>>) => void;
		let resolveFreshPage!: (value: Awaited<ReturnType<typeof getChatMessages>>) => void;
		vi.mocked(getChatMessages)
			.mockReturnValueOnce(new Promise((resolve) => {
				resolveStalePage = resolve;
			}))
			.mockReturnValueOnce(new Promise((resolve) => {
				resolveFreshPage = resolve;
			}));

		const staleLoad = chat.loadEarlierPage('chat-1');
		expect(chat.pageStates.earlier.status).toBe('loading');
		const snapshotEpoch = chat.beginSnapshotLoad();
		expect(chat.setFromPage(
			'chat-1',
			page({
				transcriptViewId: 'generation-1',
				messages: assistantEntries(301, 500),
				lastOrdinal: 500,
				pageOldestOrdinal: 301,
				pageNewestOrdinal: 500,
				hasMore: true,
			}),
			snapshotEpoch,
		)).toBe('applied');

		const freshLoad = chat.loadEarlierPage('chat-1');
		expect(chat.pageStates.earlier.status).toBe('loading');
		resolveStalePage({
			chatId: 'chat-1',
			limit: 50,
			...page({
				messages: assistantEntries(151, 200, (ordinal) => `stale-${ordinal}`),
				lastOrdinal: 500,
				pageOldestOrdinal: 151,
				pageNewestOrdinal: 200,
				hasMore: true,
			}),
		});
		await expect(staleLoad).resolves.toBe('invalidated');
		expect(chat.pageStates.earlier.status).toBe('loading');
		expect(chat.entries.some((message) => contentOf(message.message).startsWith('stale-')))
			.toBe(false);

		resolveFreshPage({
			chatId: 'chat-1',
			limit: 50,
			...page({
				messages: assistantEntries(151, 200),
				lastOrdinal: 500,
				pageOldestOrdinal: 151,
				pageNewestOrdinal: 200,
				hasMore: true,
			}),
		});
		await expect(freshLoad).resolves.toBe('loaded');

		expect(vi.mocked(getChatMessages)).toHaveBeenNthCalledWith(1, {
			chatId: 'chat-1',
			beforeOrdinal: 201,
			limit: 50,
			transcriptViewId: 'generation-1',
		});
		expect(vi.mocked(getChatMessages)).toHaveBeenNthCalledWith(2, {
			chatId: 'chat-1',
			beforeOrdinal: 201,
			limit: 50,
			transcriptViewId: 'generation-1',
		});
		expect(chat.entries.map((message) => message.ordinal)).toEqual(
			Array.from({ length: 350 }, (_, index) => index + 151),
		);
		expect(chat.pageStates.earlier.status).toBe('idle');
	});

	it('preserves live rows buffered before a same-view snapshot installs', () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat, 'chat-1', 'generation-1', [entry(1, assistant('initial'))], {
			lastOrdinal: 1,
			pageOldestOrdinal: 1,
			nextBeforeOrdinal: null,
			hasMore: false,
		});
		const snapshotEpoch = chat.beginSnapshotLoad();

		expect(applyMessages(
			chat,
			'chat-1',
			'generation-1',
			[entry(2, assistant('live during snapshot'))],
		)).toBe('applied');
		expect(chat.setFromPage(
			'chat-1',
			page({
				transcriptViewId: 'generation-1',
				messages: [entry(1, assistant('initial'))],
				lastOrdinal: 1,
			}),
			snapshotEpoch,
		)).toBe('applied');

		expect(chat.chatMessages.map(contentOf)).toEqual(['initial', 'live during snapshot']);
		expect(chat.getCursor()).toEqual({ transcriptViewId: 'generation-1', lastOrdinal: 2 });
	});

	it('preserves replacement-view live rows buffered before its snapshot installs', () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat, 'chat-1', 'generation-old', [entry(1, assistant('old'))], {
			lastOrdinal: 1,
			pageOldestOrdinal: 1,
			nextBeforeOrdinal: null,
			hasMore: false,
		});
		const snapshotEpoch = chat.beginSnapshotLoad();

		expect(applyMessages(
			chat,
			'chat-1',
			'generation-new',
			[entry(2, assistant('replacement live'))],
		)).toBe('applied');
		expect(chat.setFromPage(
			'chat-1',
			page({
				transcriptViewId: 'generation-new',
				messages: [entry(1, assistant('replacement snapshot'))],
				lastOrdinal: 1,
			}),
			snapshotEpoch,
		)).toBe('applied');

		expect(chat.chatMessages.map(contentOf)).toEqual([
			'replacement snapshot',
			'replacement live',
		]);
		expect(chat.getCursor()).toEqual({ transcriptViewId: 'generation-new', lastOrdinal: 2 });
	});

	it('persists and activates generation-scoped transcript windows', () => {
		const chat = new OverlayBackedTranscript();
		applyMessages(chat, 'chat-1', 'generation-1', [
			entry(1, user('first')),
			entry(2, assistant('second')),
		]);
		chat.transcriptCache.flush();

		const restored = new OverlayBackedTranscript();
		const result = restored.activateChat('chat-1');

		expect(result).toEqual({ count: 2, stale: false });
		expect(restored.getCursor()).toEqual({ transcriptViewId: 'generation-1', lastOrdinal: 2 });
		expect(restored.chatMessages.map(contentOf)).toEqual(['first', 'second']);
	});

	it('restores the bounded transcript window immediately', () => {
		const transcriptCache = new ChatTranscriptCache({ limit: 100 });
		const messages = Array.from({ length: 100 }, (_, index) =>
			entry(index + 1, assistant(`message-${index + 1}`)),
		);
		transcriptCache.replaceFromPage('chat-1', {
			transcriptViewId: 'generation-1',
			messages,
			lastOrdinal: 100,
			pageOldestOrdinal: 1,
			pageNewestOrdinal: 100,
			nextBeforeOrdinal: null,
			hasMore: false,
		});
		const chat = new OverlayBackedTranscript(transcriptCache);

		chat.activateChat('chat-1');

		expect(chat.visibleRows).toHaveLength(100);
		expect(chat.visibleMessageCount).toBe(INITIAL_VISIBLE_MESSAGES);
	});

	it('restores the earlier-page boundary with a cached tail window', () => {
		const transcriptCache = new ChatTranscriptCache({ limit: 100 });
		const messages = Array.from({ length: 100 }, (_, index) =>
			entry(index + 101, assistant(`message-${index + 101}`)),
		);
		transcriptCache.replaceFromPage('chat-1', {
			transcriptViewId: 'generation-1',
			messages,
			lastOrdinal: 200,
			pageOldestOrdinal: 101,
			pageNewestOrdinal: 200,
			nextBeforeOrdinal: 101,
			hasMore: true,
		});
		const chat = new OverlayBackedTranscript(transcriptCache);

		chat.activateChat('chat-1');

		expect(chat.canLoadEarlier).toBe(true);
	});

	it('keeps a partial restored transcript visible through later growth', () => {
		const transcriptCache = new ChatTranscriptCache({ limit: 100 });
		const messages = Array.from({ length: 30 }, (_, index) =>
			entry(index + 1, assistant(`message-${index + 1}`)),
		);
		transcriptCache.replaceFromPage('chat-1', {
			transcriptViewId: 'generation-1',
			messages,
			lastOrdinal: 30,
			pageOldestOrdinal: 1,
			pageNewestOrdinal: 30,
			nextBeforeOrdinal: null,
			hasMore: false,
		});
		const chat = new OverlayBackedTranscript(transcriptCache);

		chat.activateChat('chat-1');

		expect(chat.visibleRows).toHaveLength(30);
		expect(chat.visibleMessageCount).toBe(INITIAL_VISIBLE_MESSAGES);

		applyMessages(chat,
			'chat-1',
			'generation-1',
			Array.from({ length: 30 }, (_, index) =>
				entry(index + 31, assistant(`message-${index + 31}`)),
			),
		);

		expect(chat.visibleRows).toHaveLength(60);
	});

	it('does not narrow a partial window while checking for loaded earlier rows', () => {
		const chat = new OverlayBackedTranscript();
		const messages = Array.from({ length: 51 }, (_, index) =>
			entry(index + 50, assistant(`message-${index + 50}`)),
		);
		seedTranscript(chat, 'chat-1', 'generation-1', messages, {
			lastOrdinal: 100,
			pageOldestOrdinal: 50,
			nextBeforeOrdinal: 50,
			hasMore: true,
		});

		expect(chat.revealEarlierLoadedRows()).toBe(false);
		expect(chat.visibleMessageCount).toBe(INITIAL_VISIBLE_MESSAGES);

		applyMessages(chat, 'chat-1', 'generation-1', [entry(101, assistant('live'))]);

		expect(chat.visibleRows[0]).toMatchObject({ id: 'generation-1:50', ordinal: 50 });
		expect(chat.visibleRows).toHaveLength(52);
	});

	it('keeps every explicitly revealed row visible as live messages append', () => {
		const chat = new OverlayBackedTranscript();
		const messages = Array.from({ length: 175 }, (_, index) =>
			entry(index + 1, assistant(`message-${index + 1}`)),
		);
		seedTranscript(chat, 'chat-1', 'generation-1', messages, {
			lastOrdinal: 175,
			pageOldestOrdinal: 1,
			nextBeforeOrdinal: null,
			hasMore: false,
		});

		expect(chat.visibleRows).toHaveLength(INITIAL_VISIBLE_MESSAGES);
		chat.revealAllLoadedMessages();

		expect(chat.visibleRows).toHaveLength(175);
		expect(chat.visibleRows[0]).toMatchObject({ id: 'generation-1:1', ordinal: 1 });

		chat.upsertOptimisticUserInput(
			optimisticInput({ clientMessageId: 'message-176', content: 'message-176' }),
		);
		applyMessages(chat, 'chat-1', 'generation-1', [
			entry(176, user('message-176', { clientMessageId: 'message-176' })),
		]);
		applyMessages(chat, 'chat-1', 'generation-1', [entry(177, assistant('message-177'))]);

		expect(chat.visibleRows).toHaveLength(177);
		expect(chat.visibleRows[0]).toMatchObject({ id: 'generation-1:1', ordinal: 1 });
	});

	it('preserves a partially expanded visible start across a same-view snapshot', () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat, 'chat-1', 'generation-1', assistantEntries(1, 200), {
			lastOrdinal: 200,
			pageOldestOrdinal: 1,
			nextBeforeOrdinal: null,
			hasMore: false,
		});
		applyMessages(chat, 'chat-1', 'generation-1', assistantEntries(201, 300));
		chat.isUserScrolledUp = true;

		expect(chat.revealEarlierLoadedRows()).toBe(true);
		expect(chat.visibleMessageCount).toBe(200);
		expect(chat.visibleRows[0]).toMatchObject({ id: 'generation-1:101', ordinal: 101 });

		const snapshotEpoch = chat.beginSnapshotLoad();
		expect(chat.setFromPage(
			'chat-1',
			page({
				transcriptViewId: 'generation-1',
				messages: assistantEntries(201, 400),
				lastOrdinal: 400,
				pageOldestOrdinal: 201,
				pageNewestOrdinal: 400,
				hasMore: true,
			}),
			snapshotEpoch,
		)).toBe('applied');

		expect(chat.entries.map((message) => message.ordinal)).toEqual(
			Array.from({ length: 400 }, (_, index) => index + 1),
		);
		expect(chat.visibleMessageCount).toBe(300);
		expect(chat.visibleRows[0]).toMatchObject({ id: 'generation-1:101', ordinal: 101 });
		expect(chat.visibleRows.at(-1)).toMatchObject({ id: 'generation-1:400', ordinal: 400 });
	});

	it('preserves a partially expanded visible start through transient row settlement', () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat, 'chat-1', 'generation-1', assistantEntries(1, 200), {
			lastOrdinal: 200,
			pageOldestOrdinal: 1,
			nextBeforeOrdinal: null,
			hasMore: false,
		});
		applyMessages(chat, 'chat-1', 'generation-1', assistantEntries(201, 300));
		chat.isUserScrolledUp = true;
		expect(chat.revealEarlierLoadedRows()).toBe(true);
		const expectedStart = { id: 'generation-1:101', ordinal: 101 };
		expect(chat.visibleRows[0]).toMatchObject(expectedStart);

		chat.appendLocalNotice('progress', 'temporary status');
		expect(chat.visibleRows[0]).toMatchObject(expectedStart);
		chat.clearLocalNotices();
		expect(chat.visibleRows[0]).toMatchObject(expectedStart);

		chat.upsertOptimisticUserInput(optimisticInput({
			clientMessageId: 'message-301',
			content: 'message-301',
		}));
		expect(chat.visibleRows[0]).toMatchObject(expectedStart);
		expect(chat.optimisticUserInputs).toHaveLength(1);

		expect(applyMessages(chat, 'chat-1', 'generation-1', [
			entry(301, user('message-301', { clientMessageId: 'message-301' })),
		])).toBe('applied');
		expect(chat.optimisticUserInputs).toEqual([]);
		expect(chat.visibleRows[0]).toMatchObject(expectedStart);
		expect(chat.visibleRows.filter((row) => rowContentOf(row) === 'message-301')).toHaveLength(1);
		expect(chat.visibleRows.at(-1)).toMatchObject({ id: 'generation-1:301', ordinal: 301 });
	});

	it('does not re-arm expanded-window growth from replacement-generation count slack', async () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat,
			'chat-1',
			'generation-1',
			Array.from({ length: 175 }, (_, index) => entry(index + 1, assistant(`old-${index + 1}`))),
			{ lastOrdinal: 175, pageOldestOrdinal: 1, nextBeforeOrdinal: null, hasMore: false },
		);
		chat.revealAllLoadedMessages();
		const epoch = chat.beginSnapshotLoad();

		expect(
			chat.setFromPage(
				'chat-1',
				page({
					transcriptViewId: 'generation-2',
					messages: Array.from({ length: 50 }, (_, index) =>
						entry(index + 51, assistant(`new-${index + 51}`)),
					),
					lastOrdinal: 100,
					pageOldestOrdinal: 51,
					hasMore: true,
				}),
				epoch,
			),
		).toBe('applied');
		expect(chat.visibleMessageCount).toBe(INITIAL_VISIBLE_MESSAGES);

		vi.mocked(getChatMessages).mockResolvedValueOnce({
			chatId: 'chat-1',
			limit: 50,
			...page({
				transcriptViewId: 'generation-2',
				messages: Array.from({ length: 50 }, (_, index) =>
					entry(index + 1, assistant(`new-${index + 1}`)),
				),
				lastOrdinal: 100,
				pageOldestOrdinal: 1,
				hasMore: false,
			}),
		});
		await expect(chat.loadEarlierPage('chat-1')).resolves.toBe('loaded');
		applyMessages(chat,
			'chat-1',
			'generation-2',
			Array.from({ length: 126 }, (_, index) =>
				entry(index + 101, assistant(`new-${index + 101}`)),
			),
		);

		expect(chat.visibleRows).toHaveLength(150);
		expect(chat.visibleRows[0]).toMatchObject({ id: 'generation-2:77', ordinal: 77 });
	});

	it('retains expanded-window growth across a same-generation snapshot', () => {
		const chat = new OverlayBackedTranscript();
		const messages = Array.from({ length: 175 }, (_, index) =>
			entry(index + 1, assistant(`message-${index + 1}`)),
		);
		seedTranscript(chat, 'chat-1', 'generation-1', messages, {
			lastOrdinal: 175,
			pageOldestOrdinal: 1,
			nextBeforeOrdinal: null,
			hasMore: false,
		});
		chat.revealAllLoadedMessages();
		const epoch = chat.beginSnapshotLoad();

		expect(
			chat.setFromPage(
				'chat-1',
				page({
					transcriptViewId: 'generation-1',
					messages,
					lastOrdinal: 175,
					pageOldestOrdinal: 1,
				}),
				epoch,
			),
		).toBe('applied');
		applyMessages(chat, 'chat-1', 'generation-1', [entry(176, assistant('message-176'))]);

		expect(chat.visibleRows).toHaveLength(176);
		expect(chat.visibleRows[0]).toMatchObject({ id: 'generation-1:1', ordinal: 1 });
	});

	it.each([0, 20])(
		'permanently completes an initially loaded %i-message snapshot before later growth',
		(messageCount) => {
			const chat = new OverlayBackedTranscript();
			chat.activateChat('chat-1');
			const epoch = chat.beginSnapshotLoad();
			chat.setFromPage(
				'chat-1',
				{
					transcriptViewId: 'generation-1',
					messages: Array.from({ length: messageCount }, (_, index) =>
						entry(index + 1, assistant(`message-${index + 1}`)),
					),
					lastOrdinal: messageCount,
					pageOldestOrdinal: messageCount === 0 ? 0 : 1,
					pageNewestOrdinal: messageCount,
					nextBeforeOrdinal: null,
					hasMore: false,
				},
				epoch,
			);

			expect(chat.visibleMessageCount).toBe(INITIAL_VISIBLE_MESSAGES);

			applyMessages(chat,
				'chat-1',
				'generation-1',
				Array.from({ length: 40 - messageCount }, (_, index) =>
					entry(messageCount + index + 1, assistant(`new-${index + 1}`)),
				),
			);

			expect(chat.visibleRows).toHaveLength(40);
		},
	);

	it('bounds the first loaded window when a switched chat is not cached yet', () => {
		const chat = new OverlayBackedTranscript();
		const messages = Array.from({ length: 100 }, (_, index) =>
			entry(index + 1, assistant(`message-${index + 1}`)),
		);

		expect(chat.activateChat('chat-1')).toBeNull();
		const epoch = chat.beginSnapshotLoad();
		chat.setFromPage(
			'chat-1',
			{
				transcriptViewId: 'generation-1',
				messages,
				lastOrdinal: 100,
				pageOldestOrdinal: 1,
				pageNewestOrdinal: 100,
				nextBeforeOrdinal: null,
				hasMore: false,
			},
			epoch,
		);

		expect(chat.visibleRows).toHaveLength(INITIAL_VISIBLE_MESSAGES);
	});

	it('loads only the first page for initial-prompt navigation', async () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat,
			'chat-1',
			'generation-1',
			Array.from({ length: 50 }, (_, index) =>
				entry(index + 5_995, assistant(`message-${index + 5_995}`)),
			),
			{ lastOrdinal: 6_044, pageOldestOrdinal: 5_995, nextBeforeOrdinal: 5_995, hasMore: true },
		);
		vi.mocked(getChatMessages).mockResolvedValueOnce({
			chatId: 'chat-1',
			limit: 50,
			...page({
				messages: Array.from({ length: 50 }, (_, index) =>
					entry(index + 1, assistant(`message-${index + 1}`)),
				),
				lastOrdinal: 6_044,
				pageOldestOrdinal: 1,
				hasMore: false,
			}),
		});

		await expect(chat.navigateToWindow('chat-1', 'initial')).resolves.toBe('loaded');

		expect(getChatMessages).toHaveBeenCalledOnce();
		expect(getChatMessages).toHaveBeenCalledWith({
			chatId: 'chat-1',
			limit: 50,
			beforeOrdinal: 51,
			transcriptViewId: 'generation-1',
		});
		expect(chat.visibleRows).toHaveLength(50);
		expect(chat.visibleRows[0]).toMatchObject({ kind: 'message', ordinal: 1 });
		expect(chat.visibleRows.at(-1)).toMatchObject({ kind: 'message', ordinal: 50 });
		expect(chat.hasLaterMessages).toBe(true);
		expect(chat.getCursor()).toEqual({ transcriptViewId: 'generation-1', lastOrdinal: 6_044 });
		expect(chat.transcriptCache.get('chat-1')?.messages[0]).toMatchObject({ ordinal: 5_995 });
	});

	it('pages forward from the initial window until it rejoins the live transcript', async () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat,
			'chat-1',
			'generation-1',
			Array.from({ length: 50 }, (_, index) =>
				entry(index + 71, assistant(`message-${index + 71}`)),
			),
			{ lastOrdinal: 120, pageOldestOrdinal: 71, nextBeforeOrdinal: 71, hasMore: true },
		);
		vi.mocked(getChatMessages)
			.mockResolvedValueOnce({
				chatId: 'chat-1',
				limit: 50,
				...page({
					messages: Array.from({ length: 50 }, (_, index) =>
						entry(index + 1, assistant(`message-${index + 1}`)),
					),
					lastOrdinal: 120,
					pageOldestOrdinal: 1,
				}),
			})
			.mockResolvedValueOnce({
				chatId: 'chat-1',
				limit: 50,
				...page({
					messages: Array.from({ length: 50 }, (_, index) =>
						entry(index + 51, assistant(`message-${index + 51}`)),
					),
					lastOrdinal: 120,
					pageOldestOrdinal: 51,
					hasMore: true,
				}),
			})
			.mockResolvedValueOnce({
				chatId: 'chat-1',
				limit: 20,
				...page({
					messages: Array.from({ length: 20 }, (_, index) =>
						entry(index + 101, assistant(`message-${index + 101}`)),
					),
					lastOrdinal: 120,
					pageOldestOrdinal: 101,
					pageNewestOrdinal: 120,
					nextBeforeOrdinal: 101,
					hasMore: true,
				}),
			});

		await expect(chat.navigateToWindow('chat-1', 'initial')).resolves.toBe('loaded');
		await expect(chat.loadLaterPage('chat-1')).resolves.toBe('loaded');

		expect(getChatMessages).toHaveBeenNthCalledWith(2, {
			chatId: 'chat-1',
			limit: 50,
			beforeOrdinal: 101,
			transcriptViewId: 'generation-1',
		});
		expect(chat.entries).toHaveLength(100);
		expect(chat.entries.at(-1)).toMatchObject({ ordinal: 100 });
		expect(chat.hasLaterMessages).toBe(true);

		await expect(chat.loadLaterPage('chat-1')).resolves.toBe('loaded');

		expect(getChatMessages).toHaveBeenNthCalledWith(3, {
			chatId: 'chat-1',
			limit: 20,
			beforeOrdinal: 121,
			transcriptViewId: 'generation-1',
		});
		expect(chat.entries).toHaveLength(120);
		expect(chat.visibleRows).toHaveLength(120);
		expect(chat.hasLaterMessages).toBe(false);
		expect(chat.getCursor()).toEqual({ transcriptViewId: 'generation-1', lastOrdinal: 120 });
		expect(chat.transcriptCache.get('chat-1')?.messages[0]).toMatchObject({ ordinal: 71 });
	});

	it('chases live messages that arrive while paging forward from the initial window', async () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat,
			'chat-1',
			'generation-1',
			Array.from({ length: 50 }, (_, index) =>
				entry(index + 51, assistant(`message-${index + 51}`)),
			),
			{ lastOrdinal: 100, pageOldestOrdinal: 51, nextBeforeOrdinal: 51, hasMore: true },
		);
		vi.mocked(getChatMessages)
			.mockResolvedValueOnce({
				chatId: 'chat-1',
				limit: 50,
				...page({
					messages: Array.from({ length: 50 }, (_, index) =>
						entry(index + 1, assistant(`message-${index + 1}`)),
					),
					lastOrdinal: 100,
					pageOldestOrdinal: 1,
				}),
			})
			.mockResolvedValueOnce({
				chatId: 'chat-1',
				limit: 50,
				...page({
					messages: Array.from({ length: 50 }, (_, index) =>
						entry(index + 51, assistant(`message-${index + 51}`)),
					),
					lastOrdinal: 102,
					pageOldestOrdinal: 51,
					hasMore: true,
				}),
			})
			.mockResolvedValueOnce({
				chatId: 'chat-1',
				limit: 2,
				...page({
					messages: Array.from({ length: 2 }, (_, index) =>
						entry(index + 101, assistant(`message-${index + 101}`)),
					),
					lastOrdinal: 102,
					pageOldestOrdinal: 101,
					pageNewestOrdinal: 102,
					nextBeforeOrdinal: 101,
					hasMore: true,
				}),
			});

		await expect(chat.navigateToWindow('chat-1', 'initial')).resolves.toBe('loaded');
		expect(
			applyMessages(chat, 'chat-1', 'generation-1', [
				entry(101, assistant('message-101')),
				entry(102, assistant('message-102')),
			]),
		).toBe('applied');
		expect(chat.entries.at(-1)).toMatchObject({ ordinal: 50 });
		expect(chat.loadedThroughOrdinal).toBe(50);
		expect(chat.lastOrdinal).toBe(102);
		expect(chat.hasLaterMessages).toBe(true);
		const cachedAfterLive = chat.transcriptCache.get('chat-1');
		expect(cachedAfterLive?.lastOrdinal).toBe(102);
		expect(cachedAfterLive?.messages.slice(-2).map((message) => message.ordinal)).toEqual([
			101, 102,
		]);

		await expect(chat.loadLaterPage('chat-1')).resolves.toBe('loaded');
		expect(chat.entries.at(-1)).toMatchObject({ ordinal: 100 });
		expect(chat.hasLaterMessages).toBe(true);
		expect(chat.getCursor()).toEqual({ transcriptViewId: 'generation-1', lastOrdinal: 102 });

		await expect(chat.loadLaterPage('chat-1')).resolves.toBe('loaded');
		expect(chat.entries.map((item) => item.ordinal)).toEqual(
			Array.from({ length: 102 }, (_, index) => index + 1),
		);
		expect(chat.hasLaterMessages).toBe(false);
		expect(chat.getCursor()).toEqual({ transcriptViewId: 'generation-1', lastOrdinal: 102 });
	});

	it('coalesces concurrent forward page requests for the detached window', async () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat,
			'chat-1',
			'generation-1',
			Array.from({ length: 50 }, (_, index) =>
				entry(index + 51, assistant(`message-${index + 51}`)),
			),
			{ lastOrdinal: 100, pageOldestOrdinal: 51, nextBeforeOrdinal: 51, hasMore: true },
		);
		let resolveForwardPage!: (value: Awaited<ReturnType<typeof getChatMessages>>) => void;
		vi.mocked(getChatMessages)
			.mockResolvedValueOnce({
				chatId: 'chat-1',
				limit: 50,
				...page({
					messages: Array.from({ length: 50 }, (_, index) =>
						entry(index + 1, assistant(`message-${index + 1}`)),
					),
					lastOrdinal: 100,
					pageOldestOrdinal: 1,
				}),
			})
			.mockReturnValueOnce(
				new Promise((resolve) => {
					resolveForwardPage = resolve;
				}),
			);

		await expect(chat.navigateToWindow('chat-1', 'initial')).resolves.toBe('loaded');
		const firstLoad = chat.loadLaterPage('chat-1');
		const secondLoad = chat.loadLaterPage('chat-1');

		expect(getChatMessages).toHaveBeenCalledTimes(2);
		expect(chat.pageStates.later.status).toBe('loading');
		resolveForwardPage({
			chatId: 'chat-1',
			limit: 50,
			...page({
				messages: Array.from({ length: 50 }, (_, index) =>
					entry(index + 51, assistant(`message-${index + 51}`)),
				),
				lastOrdinal: 100,
				pageOldestOrdinal: 51,
				hasMore: true,
			}),
		});

		await expect(Promise.all([firstLoad, secondLoad])).resolves.toEqual(['loaded', 'loaded']);
		expect(getChatMessages).toHaveBeenCalledTimes(2);
		expect(chat.entries).toHaveLength(100);
		expect(chat.hasLaterMessages).toBe(false);
		expect(chat.pageStates.later.status).toBe('idle');
	});

	it('keeps a failed later page directional and retryable', async () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat,
			'chat-1',
			'generation-1',
			Array.from({ length: 50 }, (_, index) =>
				entry(index + 51, assistant(`message-${index + 51}`)),
			),
			{ lastOrdinal: 100, pageOldestOrdinal: 51, nextBeforeOrdinal: 51, hasMore: true },
		);
		vi.mocked(getChatMessages)
			.mockResolvedValueOnce({
				chatId: 'chat-1',
				limit: 50,
				...page({
					messages: Array.from({ length: 50 }, (_, index) =>
						entry(index + 1, assistant(`message-${index + 1}`)),
					),
					lastOrdinal: 100,
					pageOldestOrdinal: 1,
				}),
			})
			.mockRejectedValueOnce(new Error('network unavailable'))
			.mockResolvedValueOnce({
				chatId: 'chat-1',
				limit: 50,
				...page({
					messages: Array.from({ length: 50 }, (_, index) =>
						entry(index + 51, assistant(`message-${index + 51}`)),
					),
					lastOrdinal: 100,
					pageOldestOrdinal: 51,
					nextBeforeOrdinal: 51,
					hasMore: true,
				}),
			});

		await chat.navigateToWindow('chat-1', 'initial');
		await expect(chat.loadLaterPage('chat-1')).resolves.toBe('failed');

		expect(chat.pageStates.later).toEqual({
			status: 'error',
			error: 'network unavailable',
		});
		expect(chat.hasLaterMessages).toBe(true);

		await expect(chat.loadLaterPage('chat-1')).resolves.toBe('loaded');
		expect(chat.pageStates.later.status).toBe('idle');
		expect(chat.hasLaterMessages).toBe(false);
	});

	it('keeps the reconnect cursor behind an unseen initial-window server head', async () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat,
			'chat-1',
			'generation-1',
			Array.from({ length: 50 }, (_, index) =>
				entry(index + 51, assistant(`latest-${index + 51}`)),
			),
			{ lastOrdinal: 100, pageOldestOrdinal: 51, nextBeforeOrdinal: 51, hasMore: true },
		);
		let resolveInitial!: (value: Awaited<ReturnType<typeof getChatMessages>>) => void;
		vi.mocked(getChatMessages).mockReturnValueOnce(
			new Promise((resolve) => {
				resolveInitial = resolve;
			}),
		);

		const initial = chat.navigateToWindow('chat-1', 'initial');
		resolveInitial({
			chatId: 'chat-1',
			limit: 50,
			...page({
				messages: Array.from({ length: 50 }, (_, index) =>
					entry(index + 1, assistant(`initial-${index + 1}`)),
				),
				lastOrdinal: 101,
				pageOldestOrdinal: 1,
				hasMore: false,
			}),
		});

		await expect(initial).resolves.toBe('loaded');
		expect(chat.hasLaterMessages).toBe(true);
		expect(chat.lastOrdinal).toBe(101);
		expect(chat.loadedThroughOrdinal).toBe(50);
		expect(chat.getCursor()).toEqual({ transcriptViewId: 'generation-1', lastOrdinal: 100 });
		expect(chat.transcriptCache.get('chat-1')?.lastOrdinal).toBe(100);

		expect(applyMessages(chat, 'chat-1', 'generation-1', [entry(101, assistant('unseen'))])).toBe(
			'applied',
		);
		expect(chat.getCursor()).toEqual({ transcriptViewId: 'generation-1', lastOrdinal: 101 });
	});

	it('keeps the latest window when Bottom supersedes a pending Initial request', async () => {
		const chat = new OverlayBackedTranscript();
		const latestWindow = Array.from({ length: 50 }, (_, index) =>
			entry(index + 51, assistant(`latest-${index + 51}`)),
		);
		seedTranscript(chat, 'chat-1', 'generation-1', latestWindow, {
			lastOrdinal: 100,
			pageOldestOrdinal: 51,
			nextBeforeOrdinal: 51,
			hasMore: true,
		});
		let resolveInitial!: (value: Awaited<ReturnType<typeof getChatMessages>>) => void;
		vi.mocked(getChatMessages).mockReturnValueOnce(
			new Promise((resolve) => {
				resolveInitial = resolve;
			}),
		);

		const initial = chat.navigateToWindow('chat-1', 'initial');
		await expect(chat.navigateToWindow('chat-1', 'latest')).resolves.toBe('loaded');
		resolveInitial({
			chatId: 'chat-1',
			limit: 50,
			...page({
				messages: Array.from({ length: 50 }, (_, index) =>
					entry(index + 1, assistant(`initial-${index + 1}`)),
				),
				lastOrdinal: 100,
				pageOldestOrdinal: 1,
				hasMore: false,
			}),
		});

		await expect(initial).resolves.toBe('invalidated');
		expect(chat.chatMessages.map(contentOf)).toEqual(
			Array.from({ length: 50 }, (_, index) => `latest-${index + 51}`),
		);
		expect(chat.hasLaterMessages).toBe(false);
	});

	it('discards a pending window navigation after explicit invalidation', async () => {
		const chat = new OverlayBackedTranscript();
		const latestWindow = Array.from({ length: 50 }, (_, index) =>
			entry(index + 51, assistant(`latest-${index + 51}`)),
		);
		seedTranscript(chat, 'chat-1', 'generation-1', latestWindow, {
			lastOrdinal: 100,
			pageOldestOrdinal: 51,
			nextBeforeOrdinal: 51,
			hasMore: true,
		});
		let resolveInitial!: (value: Awaited<ReturnType<typeof getChatMessages>>) => void;
		vi.mocked(getChatMessages).mockReturnValueOnce(
			new Promise((resolve) => {
				resolveInitial = resolve;
			}),
		);

		const initial = chat.navigateToWindow('chat-1', 'initial');
		chat.invalidatePendingWindowNavigation();
		resolveInitial({
			chatId: 'chat-1',
			limit: 50,
			...page({
				messages: Array.from({ length: 50 }, (_, index) =>
					entry(index + 1, assistant(`initial-${index + 1}`)),
				),
				lastOrdinal: 100,
				pageOldestOrdinal: 1,
				hasMore: false,
			}),
		});

		await expect(initial).resolves.toBe('invalidated');
		expect(chat.chatMessages.map(contentOf)).toEqual(
			Array.from({ length: 50 }, (_, index) => `latest-${index + 51}`),
		);
		expect(chat.hasLaterMessages).toBe(false);
	});

	it('keeps the initial window when Initial supersedes a pending Bottom request', async () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat,
			'chat-1',
			'generation-1',
			Array.from({ length: 50 }, (_, index) =>
				entry(index + 51, assistant(`latest-${index + 51}`)),
			),
			{ lastOrdinal: 100, pageOldestOrdinal: 51, nextBeforeOrdinal: 51, hasMore: true },
		);
		chat.entries = Array.from({ length: 50 }, (_, index) =>
			entry(index + 1, assistant(`initial-${index + 1}`)),
		);
		chat.hasEarlierMessages = false;
		chat.hasLaterMessages = true;
		chat.visibleMessageCount = 50;
		let resolveLatest!: (value: Awaited<ReturnType<typeof getChatMessages>>) => void;
		vi.mocked(getChatMessages).mockReturnValueOnce(
			new Promise((resolve) => {
				resolveLatest = resolve;
			}),
		);

		const latest = chat.navigateToWindow('chat-1', 'latest');
		await expect(chat.navigateToWindow('chat-1', 'initial')).resolves.toBe('loaded');
		expect(chat.isLoadingMessages).toBe(false);
		expect(chat.loadStatus).toBe('loaded');
		resolveLatest({
			chatId: 'chat-1',
			limit: 50,
			...page({
				messages: Array.from({ length: 50 }, (_, index) =>
					entry(index + 51, assistant(`latest-${index + 51}`)),
				),
				lastOrdinal: 100,
				pageOldestOrdinal: 51,
				hasMore: true,
			}),
		});

		await expect(latest).resolves.toBe('invalidated');
		expect(chat.chatMessages.map(contentOf)).toEqual(
			Array.from({ length: 50 }, (_, index) => `initial-${index + 1}`),
		);
		expect(chat.hasLaterMessages).toBe(true);
		expect(chat.isLoadingMessages).toBe(false);
		expect(chat.loadStatus).toBe('loaded');
		expect(chat.loadError).toBeNull();
	});

	it('ignores a stale Bottom rejection after Initial restores the existing initial window', async () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat,
			'chat-1',
			'generation-1',
			Array.from({ length: 50 }, (_, index) =>
				entry(index + 51, assistant(`latest-${index + 51}`)),
			),
			{ lastOrdinal: 100, pageOldestOrdinal: 51, nextBeforeOrdinal: 51, hasMore: true },
		);
		chat.entries = Array.from({ length: 50 }, (_, index) =>
			entry(index + 1, assistant(`initial-${index + 1}`)),
		);
		chat.hasEarlierMessages = false;
		chat.hasLaterMessages = true;
		chat.visibleMessageCount = 50;
		let rejectLatest!: (reason: Error) => void;
		vi.mocked(getChatMessages).mockReturnValueOnce(
			new Promise((_resolve, reject) => {
				rejectLatest = reject;
			}),
		);

		const latest = chat.navigateToWindow('chat-1', 'latest');
		await expect(chat.navigateToWindow('chat-1', 'initial')).resolves.toBe('loaded');
		rejectLatest(new Error('stale latest failure'));

		await expect(latest).resolves.toBe('invalidated');
		expect(chat.hasLaterMessages).toBe(true);
		expect(chat.isLoadingMessages).toBe(false);
		expect(chat.loadStatus).toBe('loaded');
		expect(chat.loadError).toBeNull();
	});

	it('keeps live messages in the latest cache while viewing the initial page', async () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat,
			'chat-1',
			'generation-1',
			Array.from({ length: 50 }, (_, index) =>
				entry(index + 51, assistant(`message-${index + 51}`)),
			),
			{ lastOrdinal: 100, pageOldestOrdinal: 51, nextBeforeOrdinal: 51, hasMore: true },
		);
		vi.mocked(getChatMessages).mockResolvedValueOnce({
			chatId: 'chat-1',
			limit: 50,
			...page({
				messages: Array.from({ length: 50 }, (_, index) =>
					entry(index + 1, assistant(`message-${index + 1}`)),
				),
				lastOrdinal: 100,
				pageOldestOrdinal: 1,
				hasMore: false,
			}),
		});

		await chat.navigateToWindow('chat-1', 'initial');
		chat.upsertOptimisticUserInput(optimisticInput({ content: 'optimistic-tail' }));
		expect(chat.visibleRows).toHaveLength(50);
		expect(applyMessages(chat, 'chat-1', 'generation-1', [entry(101, assistant('live-tail'))])).toBe(
			'applied',
		);

		expect(chat.visibleRows).toHaveLength(50);
		expect(chat.visibleRows.at(-1)).toMatchObject({ kind: 'message', ordinal: 50 });
		expect(chat.getCursor()).toEqual({ transcriptViewId: 'generation-1', lastOrdinal: 101 });
		expect(chat.transcriptCache.get('chat-1')?.messages.at(-1)).toMatchObject({ ordinal: 101 });

		vi.mocked(getChatMessages).mockResolvedValueOnce({
			chatId: 'chat-1',
			limit: 50,
			...page({
				messages: Array.from({ length: 50 }, (_, index) =>
					entry(index + 52, assistant(`message-${index + 52}`)),
				),
				lastOrdinal: 101,
				pageOldestOrdinal: 52,
				hasMore: true,
			}),
		});
		await chat.navigateToWindow('chat-1', 'latest');
		expect(vi.mocked(getChatMessages)).toHaveBeenLastCalledWith({
			chatId: 'chat-1',
			limit: 50,
			transcriptViewId: 'generation-1',
		});

		expect(chat.hasLaterMessages).toBe(false);
		expect(chat.visibleRows.at(-1)).toMatchObject({ kind: 'message', ordinal: 101 });
	});

	it('replays live messages that arrive while restoring the latest window', async () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat,
			'chat-1',
			'generation-1',
			Array.from({ length: 50 }, (_, index) =>
				entry(index + 51, assistant(`latest-${index + 51}`)),
			),
			{ lastOrdinal: 100, pageOldestOrdinal: 51, nextBeforeOrdinal: 51, hasMore: true },
		);
		chat.entries = Array.from({ length: 50 }, (_, index) =>
			entry(index + 1, assistant(`initial-${index + 1}`)),
		);
		chat.loadedThroughOrdinal = 50;
		chat.hasEarlierMessages = false;
		chat.hasLaterMessages = true;
		chat.visibleMessageCount = 50;
		let resolveLatest!: (value: Awaited<ReturnType<typeof getChatMessages>>) => void;
		vi.mocked(getChatMessages).mockReturnValueOnce(
			new Promise((resolve) => {
				resolveLatest = resolve;
			}),
		);

		const latest = chat.navigateToWindow('chat-1', 'latest');
		expect(applyMessages(chat, 'chat-1', 'generation-1', [entry(101, assistant('live'))])).toBe(
			'applied',
		);
		resolveLatest({
			chatId: 'chat-1',
			limit: 50,
			...page({
				messages: Array.from({ length: 50 }, (_, index) =>
					entry(index + 51, assistant(`latest-${index + 51}`)),
				),
				lastOrdinal: 100,
				pageOldestOrdinal: 51,
				hasMore: true,
			}),
		});

		await expect(latest).resolves.toBe('loaded');
		expect(chat.entries.at(-1)).toMatchObject({ ordinal: 101, message: { content: 'live' } });
		expect(chat.transcriptCache.get('chat-1')?.messages.at(-1)).toMatchObject({ ordinal: 101 });
		expect(chat.getCursor()).toEqual({ transcriptViewId: 'generation-1', lastOrdinal: 101 });
	});

	it('keeps live rows that overtake a latest-window response', async () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat,
			'chat-1',
			'generation-1',
			Array.from({ length: 50 }, (_, index) =>
				entry(index + 51, assistant(`latest-${index + 51}`)),
			),
			{ lastOrdinal: 100, pageOldestOrdinal: 51, nextBeforeOrdinal: 51, hasMore: true },
		);
		chat.entries = Array.from({ length: 50 }, (_, index) =>
			entry(index + 1, assistant(`initial-${index + 1}`)),
		);
		chat.loadedThroughOrdinal = 50;
		chat.hasEarlierMessages = false;
		chat.hasLaterMessages = true;
		chat.visibleMessageCount = 50;
		let resolveLatest!: (value: Awaited<ReturnType<typeof getChatMessages>>) => void;
		vi.mocked(getChatMessages).mockReturnValueOnce(
			new Promise((resolve) => {
				resolveLatest = resolve;
			}),
		);

		const latest = chat.navigateToWindow('chat-1', 'latest');
		expect(applyMessages(chat, 'chat-1', 'generation-1', [entry(101, assistant('live'))])).toBe('applied');
		resolveLatest({
			chatId: 'chat-1',
			limit: 50,
			...page({
				messages: Array.from({ length: 50 }, (_, index) =>
					entry(index + 51, assistant(`latest-${index + 51}`)),
				),
				lastOrdinal: 100,
				pageOldestOrdinal: 51,
				hasMore: true,
			}),
		});

		await expect(latest).resolves.toBe('loaded');
		expect(chat.entries.at(-1)).toMatchObject({ ordinal: 101, message: { content: 'live' } });
	});

	it.each([
		{
			name: 'add',
			mutate: (chat: OverlayBackedTranscript) =>
				chat.upsertOptimisticUserInput(
					optimisticInput({
						clientMessageId: 'msg-2',
						content: 'added',
						createdAt: '2026-06-01T00:00:01.000Z',
					}),
				),
			expected: [
				optimisticInput(),
				optimisticInput({
					clientMessageId: 'msg-2',
					content: 'added',
					createdAt: '2026-06-01T00:00:01.000Z',
				}),
			],
		},
		{
			name: 'update',
			mutate: (chat: OverlayBackedTranscript) =>
				chat.upsertOptimisticUserInput(optimisticInput({ content: 'updated' })),
			expected: [optimisticInput({ content: 'updated' })],
		},
		{
			name: 'clear',
			mutate: (chat: OverlayBackedTranscript) => chat.clearOptimisticUserInput('chat-1', 'msg-1'),
			expected: [],
		},
	])(
		'preserves an optimistic-input $name while restoring the latest window',
		async ({ mutate, expected }) => {
			const chat = new OverlayBackedTranscript();
			seedTranscript(chat,
				'chat-1',
				'generation-1',
				Array.from({ length: 50 }, (_, index) =>
					entry(index + 51, assistant(`latest-${index + 51}`)),
				),
				{ lastOrdinal: 100, pageOldestOrdinal: 51, nextBeforeOrdinal: 51, hasMore: true },
			);
			chat.upsertOptimisticUserInput(optimisticInput());
			chat.entries = Array.from({ length: 50 }, (_, index) =>
				entry(index + 1, assistant(`initial-${index + 1}`)),
			);
			chat.hasEarlierMessages = false;
			chat.visibleMessageCount = 50;
			let resolveLatest!: (value: Awaited<ReturnType<typeof getChatMessages>>) => void;
			vi.mocked(getChatMessages).mockReturnValueOnce(
				new Promise((resolve) => {
					resolveLatest = resolve;
				}),
			);

			const latest = chat.navigateToWindow('chat-1', 'latest');
			mutate(chat);
			resolveLatest({
				chatId: 'chat-1',
				limit: 50,
				...page({
					messages: Array.from({ length: 50 }, (_, index) =>
						entry(index + 51, assistant(`latest-${index + 51}`)),
					),
					lastOrdinal: 100,
					pageOldestOrdinal: 51,
					hasMore: true,
				}),
			});

			await expect(latest).resolves.toBe('loaded');
			expect(chat.optimisticUserInputs).toEqual(expected);
		},
	);

	it('discards an earlier page invalidated by explicit navigation', async () => {
		const chat = new OverlayBackedTranscript();
		const latestWindow = Array.from({ length: 50 }, (_, index) =>
			entry(index + 51, assistant(`message-${index + 51}`)),
		);
		seedTranscript(chat, 'chat-1', 'generation-1', latestWindow, {
			lastOrdinal: 100,
			pageOldestOrdinal: 51,
			nextBeforeOrdinal: 51,
			hasMore: true,
		});
		let resolvePage!: (value: Awaited<ReturnType<typeof getChatMessages>>) => void;
		vi.mocked(getChatMessages).mockReturnValueOnce(
			new Promise((resolve) => {
				resolvePage = resolve;
			}),
		);

		const load = chat.loadEarlierPage('chat-1');
		chat.invalidatePendingHistoryLoad();
		resolvePage({
			chatId: 'chat-1',
			limit: 50,
			...page({
				messages: Array.from({ length: 50 }, (_, index) =>
					entry(index + 1, assistant(`message-${index + 1}`)),
				),
				lastOrdinal: 100,
				pageOldestOrdinal: 1,
				hasMore: false,
			}),
		});

		await expect(load).resolves.toBe('invalidated');
		expect(chat.chatMessages.map(contentOf)).toEqual(
			Array.from({ length: 50 }, (_, index) => `message-${index + 51}`),
		);
		expect(chat.hasEarlierMessages).toBe(true);
	});

	it('does not replace another chat when an initial-page request settles', async () => {
		const transcriptCache = new ChatTranscriptCache({ limit: 100 });
		transcriptCache.replaceFromPage('chat-2', {
			transcriptViewId: 'generation-2',
			messages: Array.from({ length: 30 }, (_, index) =>
				entry(index + 1, assistant(`chat-2-message-${index + 1}`)),
			),
			lastOrdinal: 30,
			pageOldestOrdinal: 1,
			pageNewestOrdinal: 30,
			nextBeforeOrdinal: null,
			hasMore: false,
		});
		const chat = new OverlayBackedTranscript(transcriptCache);
		seedTranscript(chat,
			'chat-1',
			'generation-1',
			Array.from({ length: 50 }, (_, index) =>
				entry(index + 51, assistant(`chat-1-message-${index + 51}`)),
			),
			{ lastOrdinal: 100, pageOldestOrdinal: 51, nextBeforeOrdinal: 51, hasMore: true },
		);
		let resolvePage!: (value: Awaited<ReturnType<typeof getChatMessages>>) => void;
		vi.mocked(getChatMessages).mockReturnValueOnce(
			new Promise((resolve) => {
				resolvePage = resolve;
			}),
		);

		const initialLoad = chat.navigateToWindow('chat-1', 'initial');
		expect(getChatMessages).toHaveBeenCalledOnce();
		chat.activateChat('chat-2');
		expect(chat.visibleRows).toHaveLength(30);

		resolvePage({
			chatId: 'chat-1',
			limit: 50,
			...page({
				messages: Array.from({ length: 50 }, (_, index) =>
					entry(index + 1, assistant(`chat-1-message-${index + 1}`)),
				),
				lastOrdinal: 100,
				pageOldestOrdinal: 1,
				hasMore: false,
			}),
		});
		await expect(initialLoad).resolves.toBe('invalidated');

		expect(chat.activeChatId).toBe('chat-2');
		expect(chat.visibleRows).toHaveLength(30);
	});

	it('lets a new chat paginate while the previous chat page request is still pending', async () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat,
			'chat-1',
			'generation-1',
			Array.from({ length: 50 }, (_, index) =>
				entry(index + 51, assistant(`chat-1-message-${index + 51}`)),
			),
			{ lastOrdinal: 100, pageOldestOrdinal: 51, nextBeforeOrdinal: 51, hasMore: true },
		);
		let resolveOldPage!: (value: Awaited<ReturnType<typeof getChatMessages>>) => void;
		let resolveNewPage!: (value: Awaited<ReturnType<typeof getChatMessages>>) => void;
		vi.mocked(getChatMessages)
			.mockReturnValueOnce(
				new Promise((resolve) => {
					resolveOldPage = resolve;
				}),
			)
			.mockReturnValueOnce(
				new Promise((resolve) => {
					resolveNewPage = resolve;
				}),
			);

		const oldLoad = chat.loadEarlierPage('chat-1');
		expect(chat.pageStates.earlier.status).toBe('loading');

		chat.activateChat('chat-2');
		expect(chat.pageStates.earlier.status).toBe('idle');
		seedTranscript(chat,
			'chat-2',
			'generation-2',
			Array.from({ length: 50 }, (_, index) =>
				entry(index + 51, assistant(`chat-2-message-${index + 51}`)),
			),
			{ lastOrdinal: 100, pageOldestOrdinal: 51, nextBeforeOrdinal: 51, hasMore: true },
		);
		expect(chat.pageStates.earlier.status).toBe('idle');

		const newLoad = chat.loadEarlierPage('chat-2');
		expect(chat.pageStates.earlier.status).toBe('loading');

		expect(getChatMessages).toHaveBeenCalledTimes(2);
		resolveOldPage({
			chatId: 'chat-1',
			limit: 50,
			...page({
				messages: Array.from({ length: 50 }, (_, index) =>
					entry(index + 1, assistant(`chat-1-message-${index + 1}`)),
				),
				lastOrdinal: 100,
				pageOldestOrdinal: 1,
				hasMore: false,
			}),
		});
		await expect(oldLoad).resolves.toBe('invalidated');

		expect(chat.activeChatId).toBe('chat-2');
		expect(chat.chatMessages[0]).toMatchObject({ content: 'chat-2-message-51' });
		expect(chat.pageStates.earlier.status).toBe('loading');

		resolveNewPage({
			chatId: 'chat-2',
			limit: 50,
			...page({
				transcriptViewId: 'generation-2',
				messages: Array.from({ length: 50 }, (_, index) =>
					entry(index + 1, assistant(`chat-2-message-${index + 1}`)),
				),
				lastOrdinal: 100,
				pageOldestOrdinal: 1,
				hasMore: false,
			}),
		});
		await expect(newLoad).resolves.toBe('loaded');

		expect(chat.chatMessages.map(contentOf)).toEqual(
			Array.from({ length: 100 }, (_, index) => `chat-2-message-${index + 1}`),
		);
		expect(chat.pageStates.earlier.status).toBe('idle');
	});

	it('loads a new chat initial page while the previous chat page request is pending', async () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat,
			'chat-1',
			'generation-1',
			Array.from({ length: 50 }, (_, index) =>
				entry(index + 51, assistant(`chat-1-message-${index + 51}`)),
			),
			{ lastOrdinal: 100, pageOldestOrdinal: 51, nextBeforeOrdinal: 51, hasMore: true },
		);
		let resolveOldPage!: (value: Awaited<ReturnType<typeof getChatMessages>>) => void;
		vi.mocked(getChatMessages)
			.mockReturnValueOnce(
				new Promise((resolve) => {
					resolveOldPage = resolve;
				}),
			)
			.mockResolvedValueOnce({
				chatId: 'chat-2',
				limit: 50,
				...page({
					transcriptViewId: 'generation-2',
					messages: Array.from({ length: 50 }, (_, index) =>
						entry(index + 1, assistant(`chat-2-message-${index + 1}`)),
					),
					lastOrdinal: 100,
					pageOldestOrdinal: 1,
					hasMore: false,
				}),
			});

		const oldLoad = chat.loadEarlierPage('chat-1');
		chat.activateChat('chat-2');
		seedTranscript(chat,
			'chat-2',
			'generation-2',
			Array.from({ length: 50 }, (_, index) =>
				entry(index + 51, assistant(`chat-2-message-${index + 51}`)),
			),
			{ lastOrdinal: 100, pageOldestOrdinal: 51, nextBeforeOrdinal: 51, hasMore: true },
		);

		await expect(chat.navigateToWindow('chat-2', 'initial')).resolves.toBe('loaded');

		expect(getChatMessages).toHaveBeenCalledTimes(2);
		expect(chat.hasEarlierMessages).toBe(false);
		expect(chat.visibleRows).toHaveLength(50);
		expect(chat.visibleRows[0]).toMatchObject({ kind: 'message', ordinal: 1 });
		expect(chat.visibleRows.at(-1)).toMatchObject({ kind: 'message', ordinal: 50 });
		expect(chat.hasLaterMessages).toBe(true);
		expect(chat.pageStates.earlier.status).toBe('idle');

		resolveOldPage({
			chatId: 'chat-1',
			limit: 50,
			...page({
				messages: Array.from({ length: 50 }, (_, index) =>
					entry(index + 1, assistant(`chat-1-message-${index + 1}`)),
				),
				lastOrdinal: 100,
				pageOldestOrdinal: 1,
				hasMore: false,
			}),
		});
		await expect(oldLoad).resolves.toBe('invalidated');

		expect(chat.activeChatId).toBe('chat-2');
		expect(chat.visibleRows[0]).toMatchObject({ kind: 'message', ordinal: 1 });
		expect(chat.pageStates.earlier.status).toBe('idle');
	});

	it('rejects an old page after switching away and back to the same chat generation', async () => {
		const chat = new OverlayBackedTranscript();
		const latestWindow = Array.from({ length: 50 }, (_, index) =>
			entry(index + 51, assistant(`chat-1-message-${index + 51}`)),
		);
		seedTranscript(chat, 'chat-1', 'generation-1', latestWindow, {
			lastOrdinal: 100,
			pageOldestOrdinal: 51,
			nextBeforeOrdinal: 51,
			hasMore: true,
		});
		let resolveOldPage!: (value: Awaited<ReturnType<typeof getChatMessages>>) => void;
		let resolveNewPage!: (value: Awaited<ReturnType<typeof getChatMessages>>) => void;
		vi.mocked(getChatMessages)
			.mockReturnValueOnce(
				new Promise((resolve) => {
					resolveOldPage = resolve;
				}),
			)
			.mockReturnValueOnce(
				new Promise((resolve) => {
					resolveNewPage = resolve;
				}),
			);

		const oldLoad = chat.loadEarlierPage('chat-1');
		chat.activateChat('chat-2');
		seedTranscript(chat, 'chat-2', 'generation-2', [entry(1, assistant('chat-2'))], {
			lastOrdinal: 1,
			pageOldestOrdinal: 1,
			nextBeforeOrdinal: null,
			hasMore: false,
		});
		chat.activateChat('chat-1');
		seedTranscript(chat, 'chat-1', 'generation-1', latestWindow, {
			lastOrdinal: 100,
			pageOldestOrdinal: 51,
			nextBeforeOrdinal: 51,
			hasMore: true,
		});
		const newLoad = chat.loadEarlierPage('chat-1');

		expect(getChatMessages).toHaveBeenCalledTimes(2);
		resolveOldPage({
			chatId: 'chat-1',
			limit: 50,
			...page({
				messages: Array.from({ length: 50 }, (_, index) =>
					entry(index + 1, assistant(`old-page-${index + 1}`)),
				),
				lastOrdinal: 100,
				pageOldestOrdinal: 1,
				hasMore: false,
			}),
		});
		await expect(oldLoad).resolves.toBe('invalidated');

		expect(chat.chatMessages.map(contentOf)).toEqual(
			Array.from({ length: 50 }, (_, index) => `chat-1-message-${index + 51}`),
		);
		expect(chat.pageStates.earlier.status).toBe('loading');

		resolveNewPage({
			chatId: 'chat-1',
			limit: 50,
			...page({
				messages: Array.from({ length: 50 }, (_, index) =>
					entry(index + 1, assistant(`chat-1-message-${index + 1}`)),
				),
				lastOrdinal: 100,
				pageOldestOrdinal: 1,
				hasMore: false,
			}),
		});
		await expect(newLoad).resolves.toBe('loaded');

		expect(chat.chatMessages.map(contentOf)).toEqual(
			Array.from({ length: 100 }, (_, index) => `chat-1-message-${index + 1}`),
		);
		expect(chat.pageStates.earlier.status).toBe('idle');
	});

	it('does not share or apply a page request from a replaced generation', async () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat,
			'chat-1',
			'generation-1',
			Array.from({ length: 50 }, (_, index) =>
				entry(index + 51, assistant(`generation-1-message-${index + 51}`)),
			),
			{ lastOrdinal: 100, pageOldestOrdinal: 51, nextBeforeOrdinal: 51, hasMore: true },
		);
		let resolveOldPage!: (value: Awaited<ReturnType<typeof getChatMessages>>) => void;
		let resolveNewPage!: (value: Awaited<ReturnType<typeof getChatMessages>>) => void;
		vi.mocked(getChatMessages)
			.mockReturnValueOnce(
				new Promise((resolve) => {
					resolveOldPage = resolve;
				}),
			)
			.mockReturnValueOnce(
				new Promise((resolve) => {
					resolveNewPage = resolve;
				}),
			);

		const oldLoad = chat.loadEarlierPage('chat-1');
		expect(chat.setFromPage('chat-1', page({
			transcriptViewId: 'generation-2',
			messages: Array.from({ length: 50 }, (_, index) =>
				entry(index + 51, assistant(`generation-2-message-${index + 51}`)),
			),
			lastOrdinal: 100, pageOldestOrdinal: 51, nextBeforeOrdinal: 51, hasMore: true,
		}), chat.beginSnapshotLoad())).toBe('applied');
		const newLoad = chat.loadEarlierPage('chat-1');

		expect(getChatMessages).toHaveBeenCalledTimes(2);
		resolveOldPage({
			chatId: 'chat-1',
			limit: 50,
			...page({
				transcriptViewId: 'generation-1',
				messages: Array.from({ length: 50 }, (_, index) =>
					entry(index + 1, assistant(`generation-1-message-${index + 1}`)),
				),
				lastOrdinal: 100,
				pageOldestOrdinal: 1,
				hasMore: false,
			}),
		});
		await expect(oldLoad).resolves.toBe('invalidated');

		expect(chat.transcriptViewId).toBe('generation-2');
		expect(chat.chatMessages[0]).toMatchObject({ content: 'generation-2-message-51' });
		expect(chat.pageStates.earlier.status).toBe('loading');

		resolveNewPage({
			chatId: 'chat-1',
			limit: 50,
			...page({
				transcriptViewId: 'generation-2',
				messages: Array.from({ length: 50 }, (_, index) =>
					entry(index + 1, assistant(`generation-2-message-${index + 1}`)),
				),
				lastOrdinal: 100,
				pageOldestOrdinal: 1,
				hasMore: false,
			}),
		});
		await expect(newLoad).resolves.toBe('loaded');

		expect(chat.chatMessages.map(contentOf)).toEqual(
			Array.from({ length: 100 }, (_, index) => `generation-2-message-${index + 1}`),
		);
		expect(chat.pageStates.earlier.status).toBe('idle');
	});

	it('detaches an earlier-page request when a buffered batch changes generation', async () => {
		const chat = new OverlayBackedTranscript();
		const latestWindow = Array.from({ length: 50 }, (_, index) =>
			entry(index + 51, assistant(`message-${index + 51}`)),
		);
		seedTranscript(chat, 'chat-1', 'generation-1', latestWindow, {
			lastOrdinal: 100,
			pageOldestOrdinal: 51,
			nextBeforeOrdinal: 51,
			hasMore: true,
		});
		let resolveOldPage!: (value: Awaited<ReturnType<typeof getChatMessages>>) => void;
		let resolveNewPage!: (value: Awaited<ReturnType<typeof getChatMessages>>) => void;
		vi.mocked(getChatMessages)
			.mockReturnValueOnce(
				new Promise((resolve) => {
					resolveOldPage = resolve;
				}),
			)
			.mockReturnValueOnce(
				new Promise((resolve) => {
					resolveNewPage = resolve;
				}),
			);

		const oldLoad = chat.loadEarlierPage('chat-1');
		const snapshotEpoch = chat.beginSnapshotLoad();
		applyMessages(chat, 'chat-1', 'generation-2', [entry(1, assistant('new generation'))]);

		expect(
			chat.setFromPage(
				'chat-1',
				page({
					transcriptViewId: 'generation-1',
					messages: latestWindow,
					lastOrdinal: 100,
					pageOldestOrdinal: 51,
					hasMore: true,
				}),
				snapshotEpoch,
			),
		).toBe('view-changed');
		expect(chat.pageStates.earlier.status).toBe('idle');

		const newLoad = chat.loadEarlierPage('chat-1');
		expect(getChatMessages).toHaveBeenCalledTimes(2);

		resolveOldPage({
			chatId: 'chat-1',
			limit: 50,
			...page({
				messages: Array.from({ length: 50 }, (_, index) =>
					entry(index + 1, assistant(`stale-${index + 1}`)),
				),
				lastOrdinal: 100,
				pageOldestOrdinal: 1,
				hasMore: false,
			}),
		});
		await expect(oldLoad).resolves.toBe('invalidated');

		expect(chat.chatMessages.map(contentOf)).toEqual(
			Array.from({ length: 50 }, (_, index) => `message-${index + 51}`),
		);
		expect(chat.pageStates.earlier.status).toBe('loading');

		resolveNewPage({
			chatId: 'chat-1',
			limit: 50,
			...page({
				messages: [],
				lastOrdinal: 100,
				pageOldestOrdinal: 0,
				pageNewestOrdinal: 50,
				hasMore: false,
			}),
		});
		await expect(newLoad).resolves.toBe('exhausted');
		expect(chat.pageStates.earlier.status).toBe('idle');
	});

	it('keeps loaded earlier selected messages while the shared cache stays windowed', () => {
		const transcriptCache = new ChatTranscriptCache({ limit: 2 });
		const chat = new OverlayBackedTranscript(transcriptCache);

		seedTranscript(chat,
			'chat-1',
			'generation-1',
			[entry(1, user('first')), entry(2, assistant('second')), entry(3, assistant('third'))],
			{ lastOrdinal: 3, pageOldestOrdinal: 1, nextBeforeOrdinal: null, hasMore: false },
		);

		expect(transcriptCache.get('chat-1')?.messages.map((item) => item.ordinal)).toEqual([2, 3]);

		const result = applyMessages(chat, 'chat-1', 'generation-1', [entry(4, assistant('fourth'))]);

		expect(result).toBe('applied');
		expect(chat.chatMessages.map(contentOf)).toEqual(['first', 'second', 'third', 'fourth']);
		expect(transcriptCache.get('chat-1')?.messages.map((item) => item.ordinal)).toEqual([3, 4]);
	});

	it('parks committed rows buffered by an obsolete snapshot and rejects its late result', () => {
		const transcriptCache = new ChatTranscriptCache({ limit: 2 });
		const chat = new OverlayBackedTranscript(transcriptCache);
		seedTranscript(chat, 'chat-1', 'generation-1', assistantEntries(1, 1), {
			lastOrdinal: 1,
			pageOldestOrdinal: 1,
			nextBeforeOrdinal: null,
			hasMore: false,
		});
		const snapshotEpoch = chat.beginSnapshotLoad();
		expect(applyMessages(chat, 'chat-1', 'generation-1', assistantEntries(2, 2))).toBe('applied');
		expect(chat.entries.map((item) => item.ordinal)).toEqual([1]);

		expect(chat.suspendForParking()).toBe(true);
		expect(chat.entries.map((item) => item.ordinal)).toEqual([1, 2]);
		expect(chat.isLoadingMessages).toBe(false);
		expect(chat.setFromPage('chat-1', page({
			messages: assistantEntries(1, 1),
			lastOrdinal: 1,
			pageOldestOrdinal: 1,
			hasMore: false,
		}), snapshotEpoch)).toBe('stale');
		expect(chat.entries.map((item) => item.ordinal)).toEqual([1, 2]);
	});

	it('[TLV5-UX.17-WEB-UNIT-04] discards an expanded interval on chat switch and restores only the exact bounded tail', () => {
		const transcriptCache = new ChatTranscriptCache({ limit: 3 });
		const chat = new OverlayBackedTranscript(transcriptCache);
		seedTranscript(chat,
			'chat-1',
			'generation-1',
			assistantEntries(1, 5),
			{ lastOrdinal: 5, pageOldestOrdinal: 1, nextBeforeOrdinal: null, hasMore: false },
		);
		applyMessages(chat, 'chat-1', 'generation-1', assistantEntries(6, 7));
		expect(chat.entries.map((item) => item.ordinal)).toEqual([1, 2, 3, 4, 5, 6, 7]);

		expect(chat.activateChat('chat-2')).toBeNull();
		expect(chat.entries).toEqual([]);

		expect(chat.activateChat('chat-1')).toEqual({ count: 3, stale: false });
		expect(chat.entries.map((item) => [item.ordinal, contentOf(item.message)])).toEqual([
			[5, 'message-5'],
			[6, 'message-6'],
			[7, 'message-7'],
		]);
		expect(chat.getCursor()).toEqual({ transcriptViewId: 'generation-1', lastOrdinal: 7 });
		expect(chat.hasLaterMessages).toBe(false);
		expect(chat.hasEarlierMessages).toBe(true);
		expect(chat.canLoadEarlier).toBe(true);
	});

	it('retains the durable uncompacted carryover notice across chat switches', () => {
		const transcriptCache = new ChatTranscriptCache({ limit: 3 });
		const chat = new OverlayBackedTranscript(transcriptCache);
		const notice = new TranscriptNoticeMessage(
			TS,
			'Earlier chat history was small enough to carry over as context.',
			undefined,
			'History carried without compaction',
		);
		seedTranscript(chat,
			'chat-1',
			'generation-1',
			[entry(1, assistant('source answer')), entry(2, notice)],
			{ lastOrdinal: 2, pageOldestOrdinal: 1, nextBeforeOrdinal: null, hasMore: false },
		);

		chat.activateChat('chat-2');
		expect(chat.activateChat('chat-1')).toEqual({ count: 2, stale: false });
		expect(chat.entries).toEqual([entry(1, assistant('source answer')), entry(2, notice)]);
	});
});

describe('Garcon Script orphan request window', () => {
	const view = '3502b645-222b-49d2-ac39-1c91f9fb1174';
	const toolId = 'garcon-script:3502b645-222b-49d2-ac39-1c91f9fb1174';
	const targetFor = (requestOrdinal: number) => ({
		chatId: 'chat-1', transcriptViewId: view, toolId, requestOrdinal,
	});
	const requestEntry = (ordinal = 5) => ({
		ordinal,
		message: new GarconScriptToolUseMessage(TS, toolId, { code: 'return 1' }, 'ordinary'),
	});
	const resultEntry = (ordinal = 120, requestOrdinal = 5) => ({
		ordinal,
		message: new ToolResultMessage(TS, toolId, {
			type: 'garcon-script-result',
			requestViewId: view,
			requestOrdinal,
			status: 'ok',
			returnKind: 'value',
			effectCount: 0,
		}, false),
	});
	const sparsePage = (
		chatId: string,
		beforeOrdinal: number,
		nextBeforeOrdinal: number | null,
		messages: TranscriptMessage[] = [],
		lastOrdinal = 300,
	) => ({
		chatId,
		limit: 50,
		...page({
			transcriptViewId: view,
			messages,
			lastOrdinal,
			pageOldestOrdinal: messages[0]?.ordinal ?? 0,
			pageNewestOrdinal: beforeOrdinal - 1,
			nextBeforeOrdinal,
			hasMore: nextBeforeOrdinal !== null,
		}),
	});

	it('reveals buffered earlier rows and merges the orphan without a network fetch', async () => {
		const chat = new OverlayBackedTranscript();
		const entries = [
			requestEntry(),
			...assistantEntries(6, 119),
			resultEntry(),
		];
		seedTranscript(chat, 'chat-1', view, entries, {
			lastOrdinal: 120,
			pageOldestOrdinal: 5,
			nextBeforeOrdinal: null,
			hasMore: false,
		});
		expect(chat.visibleRows.some((row) => row.kind === 'message' && row.ordinal === 5)).toBe(false);
		await expect(chat.loadScriptRequestWindow(targetFor(5))).resolves.toBe('loaded');
		expect(getChatMessages).not.toHaveBeenCalled();
		expect(chat.visibleRows.some((row) => row.kind === 'message' && row.ordinal === 5)).toBe(true);
	});

	it('stops after a validated response spans the target ordinal and applies the contiguous prefix', async () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat, 'chat-1', view, [resultEntry(300, 275)], {
			lastOrdinal: 300,
			pageOldestOrdinal: 300,
			nextBeforeOrdinal: 300,
			hasMore: true,
		});
		const sparseMessages = Array.from({ length: 50 }, (_, index) => 250 + index)
			.filter((ordinal) => ordinal !== 276)
			.map((ordinal) => ordinal === 275
				? requestEntry(275)
				: entry(ordinal, assistant(`Synthetic ${ordinal}`)));
		const calls: number[] = [];
		vi.mocked(getChatMessages).mockImplementation(async (request) => {
			const before = request.beforeOrdinal ?? 301;
			calls.push(before);
			if (before === 300) return sparsePage('chat-1', before, 250, sparseMessages);
			throw new Error('Older page should not be requested');
		});
		await expect(chat.loadScriptRequestWindow(targetFor(275))).resolves.toBe('loaded');
		expect(calls).toEqual([300]);
		expect(chat.entries[0]?.ordinal).toBe(250);
		expect(chat.visibleRows.some((row) => row.kind === 'message' && row.ordinal === 275)).toBe(true);
	});

	it('preserves a prepended prefix when a live row appends during the load', async () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat, 'chat-1', view, [resultEntry(300, 225)], {
			lastOrdinal: 300,
			pageOldestOrdinal: 300,
			nextBeforeOrdinal: 300,
			hasMore: true,
		});
		const calls: number[] = [];
		vi.mocked(getChatMessages).mockImplementation(async (request) => {
			const before = request.beforeOrdinal ?? 301;
			calls.push(before);
			if (before === 300) {
				expect(
					chat.applyMessages(
						'chat-1',
						view,
						[entry(301, assistant('Synthetic live tail'))],
						301,
						301,
					),
				).toBe('applied');
				return sparsePage('chat-1', before, 250, assistantEntries(250, 299));
			}
			if (before === 250) {
				const pageMessages = assistantEntries(200, 249).map((item) =>
					item.ordinal === 225 ? requestEntry(225) : item);
				return sparsePage('chat-1', before, 200, pageMessages);
			}
			throw new Error('Unexpected older page');
		});
		await expect(chat.loadScriptRequestWindow(targetFor(225))).resolves.toBe('loaded');
		expect(calls).toEqual([300, 250]);
		expect(chat.entries.some((item) => item.ordinal === 301)).toBe(true);
		expect(chat.entries.some((item) => item.ordinal === 225)).toBe(true);
		expect(chat.visibleRows.some((row) => row.kind === 'message' && row.ordinal === 301)).toBe(true);
	});

	it('caps sparse non-combined raw pages at five responses and merges a fifth-page request', async () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat, 'chat-1', view, [resultEntry(300, 60)], {
			lastOrdinal: 300,
			pageOldestOrdinal: 300,
			nextBeforeOrdinal: 300,
			hasMore: true,
		});
		const calls: number[] = [];
		vi.mocked(getChatMessages).mockImplementation(async (request) => {
			const before = request.beforeOrdinal ?? 301;
			calls.push(before);
			if (before === 100) return sparsePage('chat-1', before, 50, [requestEntry(60)]);
			return sparsePage('chat-1', before, before - 50);
		});
		await expect(chat.loadScriptRequestWindow(targetFor(60))).resolves.toBe('loaded');
		expect(calls).toEqual([300, 250, 200, 150, 100]);
		expect(chat.visibleRows.some((row) => row.kind === 'message' && row.ordinal === 60)).toBe(true);
		expect(chat.entries.some((entry) => entry.ordinal === 60)).toBe(true);
	});

	it('reports cap-reached when a sparse request would need a sixth raw response', async () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat, 'chat-1', view, [resultEntry(300, 30)], {
			lastOrdinal: 300,
			pageOldestOrdinal: 300,
			nextBeforeOrdinal: 300,
			hasMore: true,
		});
		const calls: number[] = [];
		vi.mocked(getChatMessages).mockImplementation(async (request) => {
			const before = request.beforeOrdinal ?? 301;
			calls.push(before);
			return sparsePage('chat-1', before, before - 50);
		});
		await expect(chat.loadScriptRequestWindow(targetFor(30))).resolves.toBe('cap-reached');
		expect(calls).toEqual([300, 250, 200, 150, 100]);
	});

	it('cancels a held sparse page when the active chat changes', async () => {
		const chat = new OverlayBackedTranscript();
		seedTranscript(chat, 'chat-1', view, [resultEntry(300)], {
			lastOrdinal: 300,
			pageOldestOrdinal: 300,
			nextBeforeOrdinal: 300,
			hasMore: true,
		});
		const held = Promise.withResolvers<Awaited<ReturnType<typeof getChatMessages>>>();
		vi.mocked(getChatMessages).mockReturnValueOnce(held.promise);
		const load = chat.loadScriptRequestWindow(targetFor(5));
		chat.activateChat('chat-2');
		held.resolve(sparsePage('chat-1', 300, 250));
		await expect(load).resolves.toBe('cancelled');
		expect(chat.activeChatId).toBe('chat-2');
	});
});
