import { describe, expect, it, vi } from 'vitest';
import {
	CHAT_A,
	CHAT_B,
	MODES,
	VIEW_A,
	VIEW_B,
	anchorsRead,
	assistantProgress,
	assistantReply,
	chatFromRows,
	hiddenRow,
	newestRead,
	ordinalRange,
	pageSize,
	pagingTestSetup,
	replyChat,
	rowsRead,
	shownOrdinalsOf,
	toolResult,
	userInput,
	type OpenChat,
	type TranscriptPagingHarness,
} from './transcript-paging-fixture.js';

const { paging, opened } = pagingTestSetup();
const AT_END = { top: 1031, bottom: 1040, atEnd: true } as const;

async function loadEarlierPages(
	view: OpenChat,
	harness: TranscriptPagingHarness,
	pages: number,
): Promise<void> {
	for (let page = 0; page < pages; page += 1) {
		await expect(view.scroll.requestPage('earlier', 'button')).resolves.toBe('loaded');
	}
	await harness.settle();
}

describe('leaving a chat and returning', () => {
	it.each(MODES)(
		'shows the newest rows at the end without a request, combining $mode',
		async ({ mode }) => {
			const { harness, view } = await opened(mode);
			const shown = view.shownOrdinals();

			harness.hide();
			const again = harness.show(CHAT_A);
			await harness.settle();

			expect(again).not.toBe(view);
			expect(harness.server.trail()).toEqual([newestRead(mode)]);
			expect(again.shownOrdinals()).toEqual(shown);
			expect(again.readingPosition()).toEqual(AT_END);
			expect(again.scroll.isPinnedToBottom).toBe(true);
		},
	);

	it.each(MODES)(
		'restores more than 50 rows with the half-visible row being read, and pages on from where they end, combining $mode',
		async ({ mode }) => {
			const { harness, view } = await opened(mode);
			await loadEarlierPages(view, harness, 1);
			view.scrollUpBy(30.5);
			await harness.settle();
			const loaded = view.shownOrdinals();
			expect(loaded).toHaveLength(2 * pageSize(mode));

			harness.hide();
			expect(harness.registry.hasInactiveWindow(CHAT_A)).toBe(mode === 'combined');
			const again = harness.show(CHAT_A);
			await harness.settle();

			expect(harness.server.trail()).toHaveLength(2);
			expect(again.shownOrdinals()).toEqual(loaded);
			expect(again.readingPosition()).toEqual({ top: 1000, bottom: 1010, atEnd: false });
			expect(again.scrollCommands().at(-1)).toBe(`row ${VIEW_A}:1000 at -20px`);
			expect(again.scroll.isPinnedToBottom).toBe(false);
			expect(again.transcript.isUserScrolledUp).toBe(true);
			expect(again.transcript.hasEarlierMessages).toBe(true);
			expect(harness.registry.hasInactiveWindow(CHAT_A)).toBe(false);

			await expect(again.scroll.requestPage('earlier', 'button')).resolves.toBe('loaded');

			expect(harness.server.trail().at(-1)).toBe(
				mode === 'combined' ? anchorsRead(241) : rowsRead(50, 941),
			);
			expect(again.shownOrdinals()).toEqual(
				ordinalRange(Math.max(1, 1041 - 3 * pageSize(mode)), 1040),
			);
		},
	);

	it('resumes an uncombined cached continuation that points into hidden rows', async () => {
		const harness = paging('uncombined');
		harness.server.add(
			chatFromRows([
				...Array.from({ length: 60 }, () => hiddenRow),
				...ordinalRange(61, 160).map(userInput),
			]),
		);
		const view = harness.show(CHAT_A);
		await harness.settle();
		await expect(view.scroll.requestPage('earlier', 'button')).resolves.toBe('loaded');

		const held = Promise.withResolvers<void>();
		harness.server.beforeReply = request => {
			if (request.endpoint === 'rows' && request.beforeOrdinal === 11) return held.promise;
		};
		const earlier = view.scroll.requestPage('earlier', 'button');
		await harness.flush();
		expect(harness.server.trail().at(-1)).toBe(rowsRead(50, 11));
		expect(harness.cache.get(CHAT_A)?.nextBeforeOrdinal).toBe(11);
		harness.hide();
		held.resolve();
		await expect(earlier).resolves.toBe('invalidated');
		harness.server.beforeReply = null;
		const again = harness.show(CHAT_A);
		await harness.settle();

		expect(again.shownOrdinals()).toEqual(ordinalRange(61, 160));
		expect(again.transcript.hasEarlierMessages).toBe(true);

		await expect(again.scroll.requestPage('earlier', 'button')).resolves.toBe('exhausted');
		await harness.settle();

		expect(harness.server.trail()).toEqual([
			newestRead('uncombined'),
			rowsRead(50, 111),
			rowsRead(50, 61),
			rowsRead(50, 11),
			rowsRead(50, 11),
		]);
		expect(again.shownOrdinals()).toEqual(ordinalRange(61, 160));
		expect(again.transcript.hasEarlierMessages).toBe(false);
	});

	it.each([
		{ mode: 'uncombined', oldest: 941, reading: 951, restored: 951 },
		{ mode: 'combined', oldest: 1, reading: 951, restored: 951 },
		{ mode: 'uncombined', oldest: 941, reading: 921, restored: null },
		{ mode: 'combined', oldest: 1, reading: 921, restored: 921 },
	] as const)(
		'restores row $reading if it is still among the last 100 or the chat was kept, else leaves the reader at the oldest row, combining $mode',
		async ({ mode, oldest, reading, restored }) => {
			const { harness, view } = await opened(mode);
			await loadEarlierPages(view, harness, 2);
			view.scrollUpBy(1031 - reading);
			await harness.settle();
			expect(view.readingPosition().top).toBe(reading);

			harness.hide();
			const again = harness.show(CHAT_A);
			await harness.settle();

			const top = restored ?? oldest;
			expect(harness.server.trail()).toHaveLength(3);
			expect(again.shownOrdinals()).toEqual(ordinalRange(oldest, 1040));
			expect(again.readingPosition()).toEqual({ top, bottom: top + 9, atEnd: false });
			expect(again.scrollCommands().at(-1)).toBe(
				`row ${VIEW_A}:${reading} ${restored === null ? 'missing' : 'at 0px'}`,
			);
			expect(again.scroll.isPinnedToBottom).toBe(false);

			await harness.arrive(CHAT_A, [assistantReply(131)]);

			expect(again.shownOrdinals()).toEqual(ordinalRange(oldest, 1041));
			expect(again.readingPosition().top).toBe(top);
		},
	);

	it.each([
		{ mode: 'uncombined', oldest: 991, detached: false },
		{ mode: 'combined', oldest: 1, detached: true },
	] as const)(
		'does not bring back a page that was detached from the end unless it is kept in memory, combining $mode',
		async ({ mode, oldest, detached }) => {
			const { harness, view } = await opened(mode);
			await view.scroll.scrollToTop();
			await harness.settle();
			await harness.arrive(CHAT_A, [userInput(131), assistantReply(131)]);

			harness.hide();
			const again = harness.show(CHAT_A);
			await harness.settle();

			expect(harness.server.trail()).toHaveLength(2);
			expect(again.shownOrdinals()).toEqual(ordinalRange(oldest, detached ? 400 : 1042));
			expect(again.readingPosition()).toEqual({ top: oldest, bottom: oldest + 9, atEnd: false });
			expect(again.transcript.hasLaterMessages).toBe(detached);
			expect(again.scroll.isPinnedToBottom).toBe(false);
			expect(again.scrollCommands().at(-1)).toBe(
				`row ${VIEW_A}:1 ${detached ? 'at 0px' : 'missing'}`,
			);
		},
	);

	it('counts assistant progress in the remaining anchor budget of a cached tail', async () => {
		const harness = paging('combined');
		const rows = Array.from({ length: 400 }, (_, index) => {
			const ordinal = index + 1;
			switch (index % 4) {
				case 0:
					return userInput(ordinal);
				case 1:
					return assistantReply(ordinal);
				case 2:
					return assistantProgress(ordinal);
				default:
					return toolResult(ordinal);
			}
		});
		harness.server.add(chatFromRows(rows));
		const chat = harness.standalone();
		chat.activateChat(CHAT_A);
		await chat.loadMessages(CHAT_A);

		expect(shownOrdinalsOf(chat)).toEqual(ordinalRange(267, 400));

		chat.activateChat(CHAT_B);
		chat.activateChat(CHAT_A);

		expect(shownOrdinalsOf(chat)).toEqual(ordinalRange(301, 400));

		await expect(chat.loadEarlierPage(CHAT_A)).resolves.toBe('loaded');

		expect(harness.server.trail().at(-1)).toBe(anchorsRead(301, 'backward', CHAT_A, 25));
		expect(shownOrdinalsOf(chat)).toEqual(ordinalRange(267, 400));
	});

	it.each([
		{ mode: 'uncombined', rows: 100, reread: rowsRead(100) },
		{ mode: 'combined', rows: 400, reread: newestRead('combined') },
	] as const)(
		'reads a stale tail again before restoring the row being read, combining $mode',
		async ({ mode, rows, reread }) => {
			const { harness, view } = await opened(mode);
			await loadEarlierPages(view, harness, 1);
			view.scrollUpBy(30);
			await harness.settle();

			harness.hide();
			harness.cache.markStale(CHAT_A);
			const again = harness.show(CHAT_A);
			await harness.settle();

			expect(harness.server.trail()).toEqual([
				newestRead(mode),
				mode === 'combined' ? anchorsRead(641) : rowsRead(50, 991),
				reread,
			]);
			expect(again.shownOrdinals()).toEqual(ordinalRange(1041 - rows, 1040));
			expect(again.readingPosition()).toEqual({ top: 1001, bottom: 1010, atEnd: false });
		},
	);

	it.each([
		{ mode: 'uncombined', restoredRow: false },
		{ mode: 'combined', restoredRow: true },
	] as const)(
		'drops the row being read as soon as another chat is shown, unless the chat is kept in memory, combining $mode',
		async ({ mode, restoredRow }) => {
			const { harness, view } = await opened(mode);
			harness.server.add(replyChat({ replies: 2, chatId: CHAT_B, transcriptViewId: VIEW_B }));
			view.scrollUpBy(30);
			await harness.settle();

			harness.show(CHAT_B);
			await harness.settle();
			const again = harness.show(CHAT_A);
			await harness.settle();

			expect(harness.server.trail(CHAT_A)).toHaveLength(mode === 'combined' ? 1 : 2);
			expect(again.shownOrdinals()).toEqual(
				mode === 'combined'
					? ordinalRange(1041 - pageSize(mode), 1040)
					: ordinalRange(1041 - 2 * pageSize(mode), 1040),
			);
			expect(again.readingPosition()).toEqual(
				restoredRow ? { top: 1001, bottom: 1010, atEnd: false } : AT_END,
			);
			expect(again.scroll.isPinnedToBottom).toBe(!restoredRow);
		},
	);
});

const FIVE_CHATS = ['chat-a', 'chat-b', 'chat-c', 'chat-d', 'chat-e'];

async function openAndScrollFive(harness: TranscriptPagingHarness): Promise<void> {
	for (const chatId of FIVE_CHATS) {
		harness.server.add(replyChat({ replies: 130, toolCalls: 3, chatId, transcriptViewId: VIEW_B }));
		const view = harness.show(chatId);
		await harness.settle();
		await loadEarlierPages(view, harness, 1);
		view.scrollUpBy(30);
		await harness.settle();
		harness.hide();
	}
}

describe('chats kept in memory after leaving', () => {
	it('keeps none when combining is off', async () => {
		const harness = paging('uncombined');
		await openAndScrollFive(harness);

		expect(FIVE_CHATS.map((chatId) => harness.registry.hasInactiveWindow(chatId))).toEqual([
			false,
			false,
			false,
			false,
			false,
		]);

		const again = harness.show('chat-b');
		await harness.settle();

		expect(harness.server.trail('chat-b')).toEqual([
			rowsRead(50, undefined, 'chat-b'),
			rowsRead(50, 991, 'chat-b'),
		]);
		expect(again.shownOrdinals()).toEqual(ordinalRange(941, 1040));
		expect(again.readingPosition()).toEqual(AT_END);
	});

	it('keeps up to four when combining is on, and reads the oldest one again', async () => {
		const harness = paging('combined');
		await openAndScrollFive(harness);

		expect(FIVE_CHATS.map((chatId) => harness.registry.hasInactiveWindow(chatId))).toEqual([
			false,
			true,
			true,
			true,
			true,
		]);

		const kept = harness.show('chat-b');
		await harness.settle();

		expect(harness.server.trail('chat-b')).toEqual([
			anchorsRead(undefined, 'backward', 'chat-b'),
			anchorsRead(641, 'backward', 'chat-b'),
		]);
		expect(kept.shownOrdinals()).toEqual(ordinalRange(241, 1040));
		expect(kept.readingPosition()).toEqual({ top: 1001, bottom: 1010, atEnd: false });

		harness.hide();
		const evicted = harness.show('chat-a');
		await harness.settle();

		expect(harness.server.trail('chat-a').at(-1)).toBe(
			'POST combined-messages?chat=chat-a&backward&anchorsRemaining=75&cursorOrdinal=941&transcriptViewId=22222222-2222-4222-8222-222222222222',
		);
		expect(evicted.shownOrdinals()).toEqual(ordinalRange(641, 1040));
		expect(evicted.readingPosition()).toEqual(AT_END);
	});
});
