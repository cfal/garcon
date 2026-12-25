import { describe, expect, it, vi } from 'vitest';
import {
	CHAT_A,
	MODES,
	VIEW_A,
	assistantReply,
	newestRead,
	ordinalRange,
	pagingTestSetup,
	replyChat,
	toolCall,
	toolResult,
	userInput,
	type OpenChat,
	type PagingMode,
	type TranscriptPagingHarness,
} from './transcript-paging-fixture.js';

vi.mock('$lib/api/chats.js', () => ({
	getChatMessages: vi.fn(),
	getCombinedChatMessages: vi.fn(),
}));

const paging = pagingTestSetup();
const AT_START = { top: 1, bottom: 10, atEnd: false } as const;
const READING = { top: 1001, bottom: 1010, atEnd: false } as const;

function pageSize(mode: PagingMode): number {
	return mode === 'combined' ? 400 : 50;
}

function oldestAfterScrollUp(mode: PagingMode): number {
	return 1041 - (mode === 'combined' ? 1 : 2) * pageSize(mode);
}

async function opened(
	mode: PagingMode,
): Promise<{ harness: TranscriptPagingHarness; view: OpenChat }> {
	const harness = paging(mode);
	harness.server.add(replyChat({ replies: 130, toolCalls: 3 }));
	const view = harness.show(CHAT_A);
	await harness.settle();
	return { harness, view };
}

async function streamOneTurn(harness: TranscriptPagingHarness): Promise<void> {
	await harness.arrive(CHAT_A, [userInput(131)]);
	await harness.arrive(CHAT_A, [toolCall(1000)]);
	await harness.arrive(CHAT_A, [toolResult(1000)]);
	await harness.arrive(CHAT_A, [assistantReply(131)]);
}

describe('new messages while scrolled up', () => {
	it('shows a live row once when jumping to latest after the last uncombined page was in flight', async () => {
		const harness = paging('uncombined');
		harness.server.add(replyChat({ replies: 50 }));
		const view = harness.show(CHAT_A);
		await harness.settle();
		await view.scroll.scrollToTop();
		await harness.settle();
		expect(view.shownOrdinals()).toEqual(ordinalRange(1, 50));
		const held = Promise.withResolvers<void>();
		harness.server.beforeReply = () => held.promise;
		const later = view.scroll.requestPage('later', 'button');
		await harness.flush();
		harness.server.freezeWaitingReplies();
		const arrival = harness.arrive(CHAT_A, [userInput(51)]);
		expect(view.transcript.lastOrdinal).toBe(101);
		held.resolve();
		await expect(later).resolves.toBe('loaded');
		await arrival;
		await view.scroll.scrollToLatest();
		await harness.settle();
		expect(view.shownOrdinals().filter(ordinal => ordinal === 101)).toEqual([101]);
		expect(view.readingPosition().bottom).toBe(101);
	});

	it.each(MODES)('leave the reader on the same row, combining $mode', async ({ mode }) => {
		const { harness, view } = await opened(mode);
		view.scrollUpBy(30);
		await harness.settle();
		const requests = harness.server.trail().length;

		await harness.arrive(CHAT_A, [userInput(131)]);
		const afterFirst = view.readingPosition();
		await harness.arrive(CHAT_A, [toolCall(1000)]);
		await harness.arrive(CHAT_A, [toolResult(1000)]);
		await harness.arrive(CHAT_A, [assistantReply(131)]);

		expect(afterFirst).toEqual(READING);
		expect(view.readingPosition()).toEqual(READING);
		expect(view.shownOrdinals()).toEqual(ordinalRange(oldestAfterScrollUp(mode), 1044));
		expect(view.scroll.isPinnedToBottom).toBe(false);
		expect(view.transcript.isUserScrolledUp).toBe(true);
		expect(harness.server.trail()).toHaveLength(requests);
	});

	it.each(MODES)(
		'leave the reader on the same row after a jump to the newest message, combining $mode',
		async ({ mode }) => {
			const { harness, view } = await opened(mode);
			await view.panel.navigateToTranscriptRow(
				{ chatId: CHAT_A, transcriptViewId: VIEW_A, ordinal: 1040 },
				new AbortController().signal,
				() => true,
			);
			await harness.settle();
			const reading = view.readingPosition();

			expect(view.shownOrdinals()).toEqual(ordinalRange(991, 1040));
			expect(view.transcript.hasLaterMessages).toBe(false);
			expect(view.scroll.isPinnedToBottom).toBe(false);
			expect(reading).toEqual({ top: 1031, bottom: 1040, atEnd: true });

			await streamOneTurn(harness);

			expect(view.shownOrdinals()).toEqual(ordinalRange(991, 1044));
			expect(view.readingPosition()).toEqual({
				top: reading.top,
				bottom: reading.bottom,
				atEnd: false,
			});
			expect(view.scroll.isPinnedToBottom).toBe(false);
		},
	);

	it.each(MODES)(
		'are shown when the reader comes back to the end, combining $mode',
		async ({ mode }) => {
			const { harness, view } = await opened(mode);
			view.scrollUpBy(30);
			await harness.settle();
			const requests = harness.server.trail().length;
			await streamOneTurn(harness);

			await view.scroll.scrollToLatestAndFill();
			await harness.settle();

			expect(harness.server.trail()).toHaveLength(requests);
			expect(view.shownOrdinals()).toEqual(ordinalRange(oldestAfterScrollUp(mode), 1044));
			expect(view.readingPosition()).toEqual({ top: 1035, bottom: 1044, atEnd: true });
			expect(view.scroll.isPinnedToBottom).toBe(true);
			expect(view.transcript.hasLaterMessages).toBe(false);
		},
	);

	it.each(MODES)(
		'stay out of a window that is detached from the end until the reader comes back, combining $mode',
		async ({ mode }) => {
			const { harness, view } = await opened(mode);
			await view.scroll.scrollToTop();
			await harness.settle();

			await harness.arrive(CHAT_A, [userInput(131), assistantReply(131)]);

			expect(view.shownOrdinals()).toEqual(ordinalRange(1, pageSize(mode)));
			expect(view.readingPosition()).toEqual(AT_START);
			expect(view.transcript.hasLaterMessages).toBe(true);
			expect(view.scroll.isPinnedToBottom).toBe(false);

			await view.scroll.scrollToLatestAndFill();
			await harness.settle();

			expect(harness.server.trail().at(-1)).toBe(newestRead(mode, VIEW_A));
			expect(view.shownOrdinals()).toEqual(ordinalRange(mode === 'combined' ? 649 : 993, 1042));
			expect(view.readingPosition()).toEqual({ top: 1033, bottom: 1042, atEnd: true });
			expect(view.scroll.isPinnedToBottom).toBe(true);
			expect(view.transcript.hasLaterMessages).toBe(false);
		},
	);
});
