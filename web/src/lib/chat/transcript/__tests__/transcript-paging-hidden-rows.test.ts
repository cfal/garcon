import { describe, expect, it, vi } from 'vitest';
import type { ChatMessage } from '$shared/chat-types';
import {
	CHAT_A,
	MODES,
	ROW_HEIGHT_PX,
	VIEW_A,
	anchorsRead,
	assistantReply,
	chatFromRows,
	hiddenRow,
	newestRead,
	ordinalRange,
	pagingTestSetup,
	presentedOrdinals,
	replyChat,
	rowsRead,
	userInput,
	type PagingMode,
} from './transcript-paging-fixture.js';

vi.mock('$lib/api/chats.js', () => ({
	getChatMessages: vi.fn(),
	getCombinedChatMessages: vi.fn(),
}));

const paging = pagingTestSetup();
const TALL_WINDOW = { viewportHeightPx: 110 * ROW_HEIGHT_PX };

interface ViewportOptions {
	readonly viewportHeightPx?: number;
}

async function openReplies(
	mode: PagingMode,
	replies: number,
	options: ViewportOptions & { readonly toolCalls?: number } = {},
) {
	const harness = paging(mode);
	harness.server.add(replyChat({ replies, toolCalls: options.toolCalls }));
	const view = harness.show(CHAT_A, options);
	await harness.settle();
	return { harness, view };
}

async function openRows(
	mode: PagingMode,
	rows: readonly (ChatMessage | null)[],
	options: ViewportOptions = {},
) {
	const harness = paging(mode);
	const chat = harness.server.add(chatFromRows(rows));
	const view = harness.show(CHAT_A, options);
	await harness.settle();
	return { harness, view, chat };
}

describe('rows that are loaded but not shown', () => {
	const cases = [
		{
			mode: 'uncombined',
			loaded: 80,
			shown: 50,
			reveals: true,
			pageRequests: 0,
			lastRequest: 'GET messages?chat=chat-a&limit=50',
			shownAfterPage: 80,
		},
		{
			mode: 'combined',
			loaded: 400,
			shown: 400,
			reveals: false,
			pageRequests: 1,
			lastRequest:
				'POST combined-messages?chat=chat-a&backward&anchorsRemaining=100&cursorOrdinal=641&transcriptViewId=11111111-1111-4111-8111-111111111111',
			shownAfterPage: 800,
		},
	] as const;

	it.each(cases)('are shown before any page is requested, combining $mode', async (expected) => {
		const { harness, view } = await openReplies(expected.mode, 130, { toolCalls: 3 });
		await view.panel.navigateToTranscriptRow(
			{ chatId: CHAT_A, transcriptViewId: VIEW_A, ordinal: 1010 },
			new AbortController().signal,
			() => true,
		);
		await harness.settle();
		await harness.registry.loadChatSnapshot(CHAT_A);
		await harness.settle();
		const reading = view.readingPosition();

		expect(harness.server.trail()).toEqual([
			newestRead(expected.mode),
			rowsRead(50, 1011),
			newestRead(expected.mode),
		]);
		expect(view.loadedOrdinals()).toEqual(ordinalRange(1041 - expected.loaded, 1040));
		expect(view.shownOrdinals()).toEqual(ordinalRange(1041 - expected.shown, 1040));
		expect(view.transcript.hasEarlierRowsToReveal).toBe(expected.reveals);
		expect(reading).toEqual({ top: 1001, bottom: 1010, atEnd: false });

		await expect(view.scroll.requestPage('earlier', 'button')).resolves.toBe('loaded');

		expect(harness.server.trail()).toHaveLength(3 + expected.pageRequests);
		expect(harness.server.trail().at(-1)).toBe(expected.lastRequest);
		expect(view.shownOrdinals()).toEqual(ordinalRange(1041 - expected.shownAfterPage, 1040));
		expect(view.readingPosition()).toEqual(reading);
		expect(view.transcript.hasEarlierRowsToReveal).toBe(false);
	});
});

describe('pages that hold only rows the server leaves out', () => {
	it.each(MODES)('are followed until 50 rows are visible, combining $mode', async ({ mode }) => {
		const { harness, view, chat } = await openRows(mode, [
			...ordinalRange(1, 500).map(assistantReply),
			...Array.from({ length: 50 }, () => hiddenRow),
			...ordinalRange(551, 600).map(userInput),
		]);
		const oldestShown = mode === 'combined' ? 451 : 551;

		expect(harness.server.trail()).toEqual([newestRead(mode)]);
		expect(view.shownOrdinals()).toEqual(presentedOrdinals(chat, oldestShown));
		expect(view.shownOrdinals()).toHaveLength(mode === 'combined' ? 100 : 50);
		expect(view.transcript.hasEarlierMessages).toBe(true);

		await expect(view.scroll.requestPage('earlier', 'button')).resolves.toBe('loaded');

		expect(harness.server.trail()).toEqual(
			mode === 'combined'
				? [newestRead(mode), anchorsRead(451)]
				: [newestRead(mode), rowsRead(50, 551), rowsRead(50, 501)],
		);
		expect(view.shownOrdinals()).toEqual(presentedOrdinals(chat, oldestShown - 100));
		expect(view.shownOrdinals()).toHaveLength(mode === 'combined' ? 200 : 100);

		await expect(view.scroll.requestPage('earlier', 'button')).resolves.toBe('loaded');

		expect(harness.server.trail().at(-1)).toBe(
			mode === 'combined' ? anchorsRead(351) : rowsRead(50, 451),
		);
		expect(view.shownOrdinals()).toEqual(presentedOrdinals(chat, mode === 'combined' ? 251 : 401));
	});

	it.each(MODES)(
		'are crossed with bounded requests for only the rows still missing, combining $mode',
		async ({ mode }) => {
			const { harness, view, chat } = await openRows(mode, [
				...ordinalRange(1, 520).map(assistantReply),
				...Array.from({ length: 35 }, () => hiddenRow),
				...ordinalRange(556, 600).map(userInput),
			]);
			const first = mode === 'combined' ? 466 : 516;
			const onOpenSize = mode === 'combined' ? 100 : 50;

			if (mode === 'combined') {
				expect(harness.server.trail()).toEqual([newestRead(mode)]);
			} else {
				const requests = harness.server.requests();
				expect(requests[0]).toMatchObject({ endpoint: 'rows', limit: 50 });
				expect(requests.length).toBeLessThanOrEqual(10);
				expect(
					requests.every((note) => note.endpoint === 'rows' && note.limit > 0 && note.limit <= 50),
				).toBe(true);
			}
			expect(view.shownOrdinals()).toEqual(presentedOrdinals(chat, first));
			expect(view.shownOrdinals()).toHaveLength(onOpenSize);
			expect(new Set(view.shownOrdinals()).size).toBe(onOpenSize);

			const openRequestCount = harness.server.requests().length;
			await expect(view.scroll.requestPage('earlier', 'button')).resolves.toBe('loaded');

			if (mode === 'combined') {
				expect(harness.server.trail()).toEqual([newestRead(mode), anchorsRead(first)]);
			} else {
				const requests = harness.server.requests().slice(openRequestCount);
				expect(requests[0]).toMatchObject({
					endpoint: 'rows',
					limit: 50,
					beforeOrdinal: first,
				});
				expect(requests.length).toBeLessThanOrEqual(10);
				expect(
					requests.every((note) => note.endpoint === 'rows' && note.limit > 0 && note.limit <= 50),
				).toBe(true);
			}
			expect(view.shownOrdinals()).toEqual(
				presentedOrdinals(chat, first - (mode === 'combined' ? 100 : 50)),
			);
			expect(view.shownOrdinals()).toHaveLength(2 * onOpenSize);
			expect(new Set(view.shownOrdinals()).size).toBe(2 * onOpenSize);
		},
	);

	it.each(MODES)(
		'end the history when they reach the start of the chat, combining $mode',
		async ({ mode }) => {
			const { harness, view } = await openRows(mode, [
				...Array.from({ length: 50 }, () => hiddenRow),
				...ordinalRange(51, 100).map(userInput),
			]);

			expect(view.shownOrdinals()).toEqual(ordinalRange(51, 100));
			expect(view.transcript.hasEarlierMessages).toBe(mode === 'uncombined');

			await expect(view.scroll.requestPage('earlier', 'button')).resolves.toBe(
				mode === 'uncombined' ? 'exhausted' : 'invalidated',
			);
			await harness.settle();

			expect(harness.server.trail()).toEqual(
				mode === 'combined' ? [newestRead(mode)] : [newestRead(mode), rowsRead(50, 51)],
			);
			expect(view.shownOrdinals()).toEqual(ordinalRange(51, 100));
			expect(view.transcript.hasEarlierMessages).toBe(false);
			expect(view.transcript.pageStates.earlier).toEqual({ status: 'idle', error: null });
		},
	);

	it.each(MODES)(
		'are crossed by later pages until the reader reaches the end, combining $mode',
		async ({ mode }) => {
			const { harness, view, chat } = await openRows(mode, [
				...ordinalRange(1, 100).map(assistantReply),
				...Array.from({ length: 50 }, () => hiddenRow),
				...ordinalRange(151, 250).map(userInput),
				...Array.from({ length: 50 }, () => hiddenRow),
				...ordinalRange(301, 450).map(assistantReply),
			]);
			await view.scroll.scrollToTop();
			await harness.settle();
			let pages = 0;

			while (view.transcript.hasLaterMessages && pages < 10) {
				await expect(view.scroll.requestPage('later', 'button')).resolves.toBe('loaded');
				pages += 1;
			}
			await harness.settle();

			expect(pages).toBeGreaterThan(1);
			expect(pages).toBeLessThanOrEqual(6);
			expect(view.transcript.hasLaterMessages).toBe(false);
			expect(view.transcript.pageStates.later).toEqual({ status: 'idle', error: null });
			expect(view.shownOrdinals()).toEqual(presentedOrdinals(chat));
			expect(view.shownOrdinals()).toHaveLength(350);
			expect(new Set(view.shownOrdinals()).size).toBe(350);
			expect(view.readingPosition()).toEqual({ top: 1, bottom: 10, atEnd: false });
			if (mode === 'uncombined') {
				expect(
					harness.server
						.requests()
						.every((note) => note.endpoint === 'rows' && note.limit > 0 && note.limit <= 50),
				).toBe(true);
			}
		},
	);
});

describe('a window taller than one page', () => {
	it.each(MODES)(
		'loads one page on open and fills only when the reader asks, combining $mode',
		async ({ mode }) => {
			const { harness, view } = await openReplies(mode, 260, TALL_WINDOW);
			const onOpen =
				mode === 'combined' ? [newestRead(mode), anchorsRead(421)] : [newestRead(mode)];

			expect(harness.server.trail()).toEqual(onOpen);
			expect(view.shownOrdinals()).toEqual(ordinalRange(mode === 'combined' ? 321 : 471, 520));
			expect(view.readingPosition()).toEqual(
				mode === 'combined'
					? { top: 411, bottom: 520, atEnd: true }
					: { top: 471, bottom: 520, atEnd: true },
			);

			await view.scroll.scrollToLatestAndFill();
			await harness.settle();

			expect(harness.server.trail()).toEqual(
				mode === 'combined' ? onOpen : [...onOpen, rowsRead(50, 471), rowsRead(50, 421)],
			);
			expect(view.shownOrdinals()).toEqual(ordinalRange(mode === 'combined' ? 321 : 371, 520));
			expect(view.readingPosition()).toEqual({ top: 411, bottom: 520, atEnd: true });
			expect(view.scroll.isPinnedToBottom).toBe(true);
		},
	);

	it.each(MODES)(
		'is filled with later pages after a jump to the start, combining $mode',
		async ({ mode }) => {
			const { harness, view } = await openReplies(mode, 260, TALL_WINDOW);

			await view.scroll.scrollToTop();
			await harness.settle();

			expect(harness.server.trail()).toEqual(
				mode === 'combined'
					? [
							newestRead(mode),
							anchorsRead(421),
							anchorsRead(undefined, 'forward'),
							anchorsRead(100, 'forward'),
						]
					: [newestRead(mode), rowsRead(50, 51), rowsRead(50, 101), rowsRead(50, 151)],
			);
			expect(view.shownOrdinals()).toEqual(ordinalRange(1, mode === 'combined' ? 200 : 150));
			expect(view.readingPosition()).toEqual({ top: 1, bottom: 110, atEnd: false });
			expect(view.transcript.hasLaterMessages).toBe(true);
		},
	);

	it.each(MODES)(
		'stops at the start for a chat shorter than the window, combining $mode',
		async ({ mode }) => {
			const { harness, view } = await openReplies(mode, 3, { ...TALL_WINDOW, toolCalls: 3 });

			await view.scroll.scrollToLatestAndFill();
			await harness.settle();

			expect(harness.server.trail()).toEqual([newestRead(mode)]);
			expect(view.shownOrdinals()).toEqual(ordinalRange(1, 24));
			expect(view.scroll.isPinnedToBottom).toBe(true);
		},
	);
});
