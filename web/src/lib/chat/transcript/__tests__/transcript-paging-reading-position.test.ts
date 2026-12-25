import { describe, expect, it, vi } from 'vitest';
import {
	CHAT_A,
	MODES,
	VIEW_A,
	anchorsRead,
	newestRead,
	ordinalRange,
	pagingTestSetup,
	replyChat,
	rowsRead,
	type OpenChat,
	type PagingMode,
	type TranscriptPagingHarness,
} from './transcript-paging-fixture.js';

vi.mock('$lib/api/chats.js', () => ({
	getChatMessages: vi.fn(),
	getCombinedChatMessages: vi.fn(),
}));

const paging = pagingTestSetup();
const AT_END = { top: 1031, bottom: 1040, atEnd: true } as const;
const AT_START = { top: 1, bottom: 10, atEnd: false } as const;

function pageSize(mode: PagingMode): number {
	return mode === 'combined' ? 400 : 50;
}

function startRead(mode: PagingMode): string {
	return mode === 'combined' ? anchorsRead(undefined, 'forward') : rowsRead(50, 51);
}

async function opened(
	mode: PagingMode,
	replies = 130,
): Promise<{ harness: TranscriptPagingHarness; view: OpenChat }> {
	const harness = paging(mode);
	harness.server.add(replyChat({ replies, toolCalls: 3 }));
	const view = harness.show(CHAT_A);
	await harness.settle();
	return { harness, view };
}

describe('the reading position while paging', () => {
	it.each(MODES)(
		'stays on the same row when scrolling to the loaded edge brings in earlier history, combining $mode',
		async ({ mode }) => {
			const { harness, view } = await opened(mode);
			const oldest = 1041 - pageSize(mode);

			view.scrollUpBy(mode === 'combined' ? 395 : 30);
			const reading = view.readingPosition();
			await harness.settle();

			expect(reading).toEqual(
				mode === 'combined'
					? { top: oldest, bottom: oldest + 9, atEnd: false }
					: { top: 1001, bottom: 1010, atEnd: false },
			);
			expect(view.readingPosition()).toEqual(reading);
			expect(harness.server.trail()).toEqual([
				newestRead(mode),
				mode === 'combined' ? anchorsRead(oldest) : rowsRead(50, 991),
			]);
			expect(view.shownOrdinals()).toEqual(ordinalRange(oldest - pageSize(mode), 1040));
			expect(view.scroll.isPinnedToBottom).toBe(false);
			expect(view.transcript.isUserScrolledUp).toBe(true);
		},
	);

	it.each(MODES)(
		'sees the same rows with the new history above after loading earlier history at the end, and stops following the end, combining $mode',
		async ({ mode }) => {
			const { view } = await opened(mode);

			await expect(view.scroll.requestPage('earlier', 'button')).resolves.toBe('loaded');

			expect(view.shownOrdinals()).toEqual(ordinalRange(1041 - 2 * pageSize(mode), 1040));
			expect(view.readingPosition()).toEqual(AT_END);
			expect(view.scroll.isPinnedToBottom).toBe(false);
			expect(view.transcript.isUserScrolledUp).toBe(true);
		},
	);

	it.each(MODES)(
		'does not move when a later page is loaded from the start, combining $mode',
		async ({ mode }) => {
			const { harness, view } = await opened(mode);
			await view.scroll.scrollToTop();
			await harness.settle();

			await expect(view.scroll.requestPage('later', 'button')).resolves.toBe('loaded');

			expect(harness.server.trail().at(-1)).toBe(
				mode === 'combined' ? anchorsRead(400, 'forward') : rowsRead(50, 101),
			);
			expect(view.shownOrdinals()).toEqual(ordinalRange(1, 2 * pageSize(mode)));
			expect(view.readingPosition()).toEqual(AT_START);
			expect(view.transcript.hasLaterMessages).toBe(true);
		},
	);
});

describe('a later page requested while an earlier page is loading', () => {
	it.each(MODES)(
		'finishes the earlier page in uncombined mode and preempts it in combined mode, combining $mode',
		async ({ mode }) => {
			const harness = paging(mode);
			harness.server.add(replyChat({ replies: 520 }));
			const view = harness.show(CHAT_A);
			await harness.settle();
			await view.panel.navigateToTranscriptRow(
				{ chatId: CHAT_A, transcriptViewId: VIEW_A, ordinal: 417 },
				new AbortController().signal,
				() => true,
			);
			await harness.settle();
			const replies: PromiseWithResolvers<void>[] = [];
			harness.server.beforeReply = () => {
				const reply = Promise.withResolvers<void>();
				replies.push(reply);
				return reply.promise;
			};

			const earlier = view.scroll.requestPage('earlier', 'button');
			await harness.flush();
			const later = view.scroll.requestPage('later', 'button');
			await harness.flush();

			expect(replies).toHaveLength(mode === 'combined' ? 2 : 1);

			if (mode === 'uncombined') {
				await expect(later).resolves.toBe('invalidated');
				replies[0]?.resolve();
				await expect(earlier).resolves.toBe('loaded');

				expect(view.shownOrdinals()).toEqual(ordinalRange(318, 417));
				expect(view.transcript.hasLaterMessages).toBe(true);
			} else {
				replies[1]?.resolve();
				await expect(later).resolves.toBe('loaded');
				expect(view.shownOrdinals()).toEqual(ordinalRange(368, 517));

				replies[0]?.resolve();
				await expect(earlier).resolves.toBe('invalidated');
				expect(view.shownOrdinals()).toEqual(ordinalRange(368, 517));
			}
			await harness.settle();

			expect(harness.server.trail()).toEqual(
				mode === 'combined'
					? [newestRead(mode), rowsRead(50, 418), anchorsRead(368), anchorsRead(417, 'forward')]
					: [newestRead(mode), rowsRead(50, 418), rowsRead(50, 368)],
			);
			expect(view.transcript.pageStates).toEqual({
				earlier: { status: 'idle', error: null },
				later: { status: 'idle', error: null },
			});
		},
	);
});

describe('jumping to a message', () => {
	it.each(MODES)(
		'centres a message that is already loaded without a request, combining $mode',
		async ({ mode }) => {
			const { harness, view } = await opened(mode);
			const row = (ordinal: number) => ({
				chatId: CHAT_A,
				transcriptViewId: VIEW_A,
				rowId: `${VIEW_A}:${ordinal}`,
			});

			view.transcript.revealAllLoadedMessages();
			await expect(view.scroll.jumpToMessageRow(row(1015))).resolves.toBe('completed');

			expect(harness.server.trail()).toEqual([newestRead(mode)]);
			expect(view.readingPosition()).toEqual({ top: 1010, bottom: 1020, atEnd: false });
			expect(view.scroll.isPinnedToBottom).toBe(false);
			expect(view.scrollCommands().at(-1)).toBe(`row ${VIEW_A}:1015 center`);

			await expect(view.scroll.jumpToMessageRow(row(1040))).resolves.toBe('completed');

			expect(view.readingPosition()).toEqual(AT_END);
			expect(view.scroll.isPinnedToBottom).toBe(true);
		},
	);

	it.each(MODES)(
		'loads the 50 rows that end at a message that was not loaded and shows it at the bottom of the view, combining $mode',
		async ({ mode }) => {
			const { harness, view } = await opened(mode);

			await expect(
				view.panel.navigateToTranscriptRow(
					{ chatId: CHAT_A, transcriptViewId: VIEW_A, ordinal: 417 },
					new AbortController().signal,
					() => true,
				),
			).resolves.toBe('completed');
			await harness.settle();

			expect(harness.server.trail()).toEqual([newestRead(mode), rowsRead(50, 418)]);
			expect(view.shownOrdinals()).toEqual(ordinalRange(368, 417));
			expect(view.readingPosition()).toEqual({ top: 408, bottom: 417, atEnd: true });
			expect(view.transcript.hasEarlierMessages).toBe(true);
			expect(view.transcript.hasLaterMessages).toBe(true);
			expect(view.scroll.isPinnedToBottom).toBe(false);
			expect(view.transcript.isUserScrolledUp).toBe(true);
			expect(view.scrollCommands().at(-1)).toBe(`row ${VIEW_A}:417 center`);

			await expect(view.scroll.requestPage('earlier', 'button')).resolves.toBe('loaded');

			expect(harness.server.trail().at(-1)).toBe(
				mode === 'combined' ? anchorsRead(368) : rowsRead(50, 368),
			);
			expect(view.shownOrdinals()).toEqual(ordinalRange(mode === 'combined' ? 1 : 318, 417));
		},
	);

	it.each(MODES)('jumps to the start on one request, combining $mode', async ({ mode }) => {
		const { harness, view } = await opened(mode);

		await view.scroll.scrollToTop();
		await harness.settle();

		expect(harness.server.trail()).toEqual([newestRead(mode), startRead(mode)]);
		expect(view.shownOrdinals()).toEqual(ordinalRange(1, pageSize(mode)));
		expect(view.readingPosition()).toEqual(AT_START);
		expect(view.transcript.hasEarlierMessages).toBe(false);
		expect(view.transcript.hasLaterMessages).toBe(true);
		expect(view.scroll.isPinnedToBottom).toBe(false);
		expect(view.scrollCommands().at(-1)).toBe('start');
	});

	it.each(MODES)('jumps to the end on one request, combining $mode', async ({ mode }) => {
		const { harness, view } = await opened(mode);
		await view.scroll.scrollToTop();
		await harness.settle();

		await view.scroll.scrollToLatestAndFill();
		await harness.settle();

		expect(harness.server.trail()).toEqual([
			newestRead(mode),
			startRead(mode),
			newestRead(mode, VIEW_A),
		]);
		expect(view.shownOrdinals()).toEqual(ordinalRange(1041 - pageSize(mode), 1040));
		expect(view.readingPosition()).toEqual(AT_END);
		expect(view.transcript.hasEarlierMessages).toBe(true);
		expect(view.transcript.hasLaterMessages).toBe(false);
		expect(view.scroll.isPinnedToBottom).toBe(true);
		expect(view.scrollCommands().at(-1)).toBe('end');
	});

	it.each(MODES)(
		'sends no request when the whole chat is shorter than a page, combining $mode',
		async ({ mode }) => {
			const { harness, view } = await opened(mode, 5);

			await view.scroll.scrollToTop();
			await harness.settle();
			await view.scroll.scrollToLatestAndFill();
			await harness.settle();

			expect(harness.server.trail()).toEqual([newestRead(mode)]);
			expect(view.shownOrdinals()).toEqual(ordinalRange(1, 40));
			expect(view.readingPosition()).toEqual({ top: 31, bottom: 40, atEnd: true });
			expect(view.scroll.isPinnedToBottom).toBe(true);
		},
	);
});
