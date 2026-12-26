import { describe, expect, it, vi } from 'vitest';
import { ApiError } from '$lib/api/client.js';
import {
	CHAT_A,
	CHAT_B,
	MODES,
	VIEW_A,
	VIEW_B,
	activationRead,
	anchorsRead,
	assistantReply,
	newestRead,
	ordinalRange,
	pageSize,
	pagingTestSetup,
	replyChat,
	rowsRead,
	shownOrdinalsOf,
	type PagingMode,
	type TranscriptPagingHarness,
	type TranscriptRequestNote,
} from './transcript-paging-fixture.js';

const { paging, opened } = pagingTestSetup();
const IDLE = { status: 'idle', error: null } as const;
const LOADING = { status: 'loading', error: null } as const;
const RETRYING = { status: 'loading', error: 'Synthetic server failure' } as const;
const FAILED = { status: 'error', error: 'Synthetic server failure' } as const;
function earlierRead(mode: PagingMode): string {
	return mode === 'combined' ? anchorsRead(641) : rowsRead(50, 991);
}

function silenceConsoleError() {
	return vi.spyOn(console, 'error').mockImplementation(() => {});
}

function failWith(harness: TranscriptPagingHarness, ...messages: string[]): void {
	const pending = [...messages];
	harness.server.beforeReply = () => {
		if (pending.length === 0) return;
		throw new ApiError(500, pending.shift() ?? 'Unexpected request', 'INTERNAL');
	};
}

describe('a page that fails to load', () => {
	it.each(MODES)(
		'leaves the rows as they were, shows the failure and is not retried on its own, combining $mode',
		async ({ mode }) => {
			const { harness, view } = await opened(mode);
			const shown = view.shownOrdinals();
			silenceConsoleError();
			failWith(harness, 'Synthetic server failure');

			await expect(view.scroll.requestPage('earlier', 'button')).resolves.toBe('failed');

			expect(harness.server.trail()).toEqual([newestRead(mode), earlierRead(mode)]);
			expect(view.shownOrdinals()).toEqual(shown);
			expect(view.transcript.pageStates.earlier).toEqual(FAILED);

			await expect(view.scroll.requestPage('earlier', 'scroll')).resolves.toBe('invalidated');

			expect(harness.server.trail()).toHaveLength(2);
			expect(view.transcript.pageStates.earlier).toEqual(FAILED);
		},
	);

	it.each(MODES)(
		'is retried on request and keeps the failure visible until the new page has arrived, combining $mode',
		async ({ mode }) => {
			const { harness, view } = await opened(mode);
			silenceConsoleError();
			failWith(harness, 'Synthetic server failure');
			await expect(view.scroll.requestPage('earlier', 'button')).resolves.toBe('failed');
			const held = Promise.withResolvers<void>();
			harness.server.beforeReply = () => held.promise;

			const retry = view.scroll.requestPage('earlier', 'button');
			await harness.flush();

			expect(harness.server.trail()).toEqual([
				newestRead(mode),
				earlierRead(mode),
				earlierRead(mode),
			]);
			expect(view.transcript.pageStates.earlier).toEqual(RETRYING);
			expect(view.shownOrdinals()).toHaveLength(pageSize(mode));

			held.resolve();
			await expect(retry).resolves.toBe('loaded');

			expect(view.shownOrdinals()).toEqual(ordinalRange(1041 - 2 * pageSize(mode), 1040));
			expect(view.transcript.pageStates.earlier).toEqual(IDLE);
		},
	);

	it.each(MODES)(
		'reports a second failure when the retry fails too, combining $mode',
		async ({ mode }) => {
			const { harness, view } = await opened(mode);
			silenceConsoleError();
			failWith(harness, 'Synthetic server failure', 'Synthetic outage');

			await expect(view.scroll.requestPage('earlier', 'button')).resolves.toBe('failed');
			await expect(view.scroll.requestPage('earlier', 'button')).resolves.toBe('failed');

			expect(harness.server.trail()).toEqual([
				newestRead(mode),
				earlierRead(mode),
				earlierRead(mode),
			]);
			expect(view.shownOrdinals()).toHaveLength(pageSize(mode));
			expect(view.transcript.pageStates.earlier).toEqual({
				status: 'error',
				error: 'Synthetic outage',
			});
		},
	);

	it.each(MODES)('recovers a chat that failed to open, combining $mode', async ({ mode }) => {
		const harness = paging(mode);
		harness.server.add(replyChat({ replies: 130, toolCalls: 3 }));
		silenceConsoleError();
		harness.server.beforeReply = () => {
			throw new ApiError(503, 'Synthetic outage', 'UNAVAILABLE');
		};
		const view = harness.show(CHAT_A);
		await harness.settle();

		expect(view.transcript.loadStatus).toBe('error');
		expect(view.transcript.loadError).toBe('Synthetic outage');
		expect(view.shownOrdinals()).toEqual([]);
		expect(view.scroll.isPinnedToBottom).toBe(true);

		harness.server.beforeReply = null;
		await harness.registry.loadChatSnapshot(CHAT_A, { minimumLimit: 0, purpose: 'activation' });
		await harness.settle();

		expect(harness.server.trail()).toEqual([newestRead(mode), activationRead(mode)]);
		expect(view.transcript.loadStatus).toBe('loaded');
		expect(view.transcript.loadError).toBeNull();
		expect(view.shownOrdinals()).toEqual(ordinalRange(1041 - pageSize(mode), 1040));
	});
});

describe('a view replaced during a load', () => {
	const replacedView = [
		{ mode: 'uncombined', reloadedFrom: 71 },
		{ mode: 'combined', reloadedFrom: 21 },
	] as const;

	it.each(
		replacedView.flatMap((replacement) =>
			[false, true].map((alreadyAnswered) => ({ ...replacement, alreadyAnswered })),
		),
	)(
		'drops an earlier page that was loading for the old view, combining $mode, answered before the view changed: $alreadyAnswered',
		async ({ mode, reloadedFrom, alreadyAnswered }) => {
			const { harness, view } = await opened(mode);
			const error = silenceConsoleError();
			const held = Promise.withResolvers<void>();
			harness.server.beforeReply = () => held.promise;
			const page = view.scroll.requestPage('earlier', 'button');
			await harness.flush();

			if (alreadyAnswered) harness.server.freezeWaitingReplies();
			harness.server.replaceView(CHAT_A, VIEW_B, ordinalRange(1, 120).map(assistantReply));
			harness.registry.handleViewReplacement(CHAT_A);
			held.resolve();
			await expect(page).resolves.toBe('invalidated');
			await harness.flush();

			expect(harness.server.trail()).toEqual([newestRead(mode), earlierRead(mode)]);
			expect(error).not.toHaveBeenCalled();
			expect(view.transcript.transcriptViewId).toBe(VIEW_A);
			expect(view.shownOrdinals()).toEqual(ordinalRange(1041 - pageSize(mode), 1040));
			expect(view.transcript.pageStates.earlier).toEqual(IDLE);

			await harness.registry.loadChatSnapshot(CHAT_A);
			await harness.settle();

			expect(harness.server.trail().at(-1)).toBe(newestRead(mode));
			expect(view.transcript.transcriptViewId).toBe(VIEW_B);
			expect(view.shownOrdinals()).toEqual(ordinalRange(reloadedFrom, 120));
		},
	);

	it.each(
		MODES.flatMap(({ mode }) =>
			(['earlier', 'later'] as const).map((direction) => ({ mode, direction })),
		),
	)(
		'reloads by itself when only the server replaced the view during a $direction page, combining $mode',
		async ({ mode, direction }) => {
			const { harness, view } = await opened(mode);
			if (direction === 'later') {
				await view.scroll.scrollToTop();
				await harness.settle();
			}
			const held = Promise.withResolvers<void>();
			harness.server.beforeReply = () => held.promise;
			const page = view.scroll.requestPage(direction, 'button');
			await harness.flush();

			harness.server.replaceView(CHAT_A, VIEW_B, ordinalRange(1, 120).map(assistantReply));
			held.resolve();
			await page;
			await harness.settle();

			expect(view.transcript.transcriptViewId).toBe(VIEW_B);
			expect(view.transcript.loadStatus).toBe('loaded');
			expect(view.shownOrdinals()).toEqual(ordinalRange(mode === 'combined' ? 21 : 71, 120));
			expect(view.transcript.pageStates[direction]).toEqual(IDLE);
			expect(harness.server.trail().at(-1)).toBe(
				mode === 'combined' ? activationRead(mode) : newestRead(mode),
			);
		},
	);

	it.each([
		{
			mode: 'uncombined',
			reloadedFrom: 71,
			requests: [rowsRead(50)],
		},
		{
			mode: 'combined',
			reloadedFrom: 21,
			requests: [
				newestRead('combined'),
				'POST combined-messages?chat=chat-a&backward&anchorsRemaining=50&cursorOrdinal=71&transcriptViewId=22222222-2222-4222-8222-222222222222',
			],
		},
	] as const)(
		'drops a late response from the old view after a native reload replaced it, combining $mode',
		async ({ mode, reloadedFrom, requests }) => {
			const harness = paging(mode);
			harness.server.add(replyChat({ replies: 130, toolCalls: 3 }));
			const error = silenceConsoleError();
			const applyReload = harness.registry.captureNativeReload(CHAT_A);
			const held = Promise.withResolvers<void>();
			harness.server.beforeReply = () => held.promise;
			const view = harness.show(CHAT_A);
			await harness.flush();

			harness.server.freezeWaitingReplies();
			harness.server.replaceView(CHAT_A, VIEW_B, ordinalRange(1, 120).map(assistantReply));
			applyReload(harness.server.newestPage(CHAT_A));
			held.resolve();
			await harness.settle();

			expect(view.transcript.transcriptViewId).toBe(VIEW_B);
			expect(view.transcript.loadStatus).toBe('loaded');
			expect(view.shownOrdinals()).toEqual(ordinalRange(reloadedFrom, 120));
			expect(error).not.toHaveBeenCalled();
			expect(harness.server.trail()).toEqual(requests);
		},
	);
});

describe('a view replaced before a jump to the end', () => {
	it.each(MODES)('shows the new view instead of the old rows, combining $mode', async ({ mode }) => {
		const { harness, view } = await opened(mode);
		await view.scroll.scrollToTop();
		await harness.settle();

		harness.server.replaceView(CHAT_A, VIEW_B, ordinalRange(1, 120).map(assistantReply));
		await view.scroll.scrollToLatest();
		await harness.settle();

		expect(view.transcript.transcriptViewId).toBe(VIEW_B);
		expect(view.shownOrdinals()).toEqual(ordinalRange(mode === 'combined' ? 21 : 71, 120));
	});
});

describe('an obsolete page after switching away and back to the same view', () => {
	function holdRepliesFor(
		harness: TranscriptPagingHarness,
		chatId: string,
	): PromiseWithResolvers<void>[] {
		const replies: PromiseWithResolvers<void>[] = [];
		const hold = (request: TranscriptRequestNote): Promise<void> | undefined => {
			if (request.chatId !== chatId) return undefined;
			const reply = Promise.withResolvers<void>();
			replies.push(reply);
			return reply.promise;
		};
		harness.server.beforeReply = hold;
		return replies;
	}

	async function openReader(mode: PagingMode, host: 'mounted' | 'standalone') {
		if (host === 'mounted') {
			const { harness, view } = await opened(mode);
			harness.server.add(replyChat({ replies: 2, chatId: CHAT_B, transcriptViewId: VIEW_B }));
			let current = view;
			return {
				harness,
				transcript: () => current.transcript,
				loadEarlier: () => current.scroll.requestPage('earlier', 'button'),
				async switchAwayAndBack() {
					harness.show(CHAT_B);
					await harness.flush();
					current = harness.show(CHAT_A);
					await harness.flush();
				},
			};
		}
		const harness = paging(mode);
		harness.server.add(replyChat({ replies: 130, toolCalls: 3 }));
		const transcript = harness.standalone();
		transcript.activateChat(CHAT_A);
		await transcript.loadMessages(CHAT_A);
		return {
			harness,
			transcript: () => transcript,
			loadEarlier: () => transcript.loadEarlierPage(CHAT_A),
			async switchAwayAndBack() {
				transcript.activateChat(CHAT_B);
				transcript.activateChat(CHAT_A);
			},
		};
	}

	const readers = [
		{ host: 'mounted', mode: 'uncombined', newestFrom: 991, pagedFrom: 941 },
		{ host: 'mounted', mode: 'combined', newestFrom: 641, pagedFrom: 241 },
		{ host: 'standalone', mode: 'uncombined', newestFrom: 991, pagedFrom: 941 },
		{ host: 'standalone', mode: 'combined', newestFrom: 941, pagedFrom: 641 },
	] as const;

	it.each(
		readers.flatMap((reader) =>
			(['reply', 'failure'] as const).map((outcome) => ({ ...reader, outcome })),
		),
	)(
		'ignores its $outcome while the newer page loads on a $host transcript, combining $mode',
		async ({ host, mode, newestFrom, pagedFrom, outcome }) => {
			const { harness, transcript, loadEarlier, switchAwayAndBack } = await openReader(mode, host);
			const error = silenceConsoleError();
			const replies = holdRepliesFor(harness, CHAT_A);
			const obsoletePage = loadEarlier();
			await harness.flush();
			await switchAwayAndBack();
			const currentPage = loadEarlier();
			await harness.flush();
			expect(replies).toHaveLength(2);

			if (outcome === 'reply') replies[0]?.resolve();
			else replies[0]?.reject(new ApiError(503, 'Synthetic outage', 'UNAVAILABLE'));
			await harness.flush();
			await expect(obsoletePage).resolves.toBe('invalidated');

			expect(shownOrdinalsOf(transcript())).toEqual(ordinalRange(newestFrom, 1040));
			expect(transcript().pageStates.earlier).toEqual(LOADING);

			replies[1]?.resolve();
			await expect(currentPage).resolves.toBe('loaded');

			expect(error).not.toHaveBeenCalled();
			expect(harness.server.requests(CHAT_A)).toHaveLength(3);
			expect(shownOrdinalsOf(transcript())).toEqual(ordinalRange(pagedFrom, 1040));
			expect(transcript().pageStates.earlier).toEqual(IDLE);
		},
	);
});
