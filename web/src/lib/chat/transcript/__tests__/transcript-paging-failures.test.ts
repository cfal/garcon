import { describe, expect, it, vi } from 'vitest';
import { ApiError } from '$lib/api/client.js';
import type { ChatMessagesRequest } from '$shared/chat-view';
import type { TranscriptAnchorRequest } from '$shared/transcript-anchor-page';
import {
	CHAT_A,
	CHAT_B,
	MODES,
	VIEW_A,
	VIEW_B,
	anchorsRead,
	assistantReply,
	newestRead,
	ordinalRange,
	pagingTestSetup,
	replyChat,
	rowsRead,
	shownOrdinalsOf,
	type OpenChat,
	type PagingMode,
	type TranscriptPagingHarness,
	type TranscriptRequestNote,
} from './transcript-paging-fixture.js';

vi.mock('$lib/api/chats.js', () => ({
	getChatMessages: vi.fn(),
	getCombinedChatMessages: vi.fn(),
}));

const paging = pagingTestSetup();
const IDLE = { status: 'idle', error: null } as const;
const LOADING = { status: 'loading', error: null } as const;
const RETRYING = { status: 'loading', error: 'Synthetic server failure' } as const;
const FAILED = { status: 'error', error: 'Synthetic server failure' } as const;
const ACTIVATION = {
	uncombined: 'GET messages?chat=chat-a&limit=50&purpose=activation',
	combined: 'POST combined-messages?chat=chat-a&backward&anchorsRemaining=100&purpose=activation',
} as const;

function pageSize(mode: PagingMode): number {
	return mode === 'combined' ? 400 : 50;
}

function earlierRead(mode: PagingMode): string {
	return mode === 'combined' ? anchorsRead(641) : rowsRead(50, 991);
}

function silenceConsoleError() {
	return vi.spyOn(console, 'error').mockImplementation(() => {});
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

		expect(harness.server.trail()).toEqual([newestRead(mode), ACTIVATION[mode]]);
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
				mode === 'combined' ? ACTIVATION.combined : newestRead(mode),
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

	it.each(MODES)(
		'is rejected without an error while the newer page is still loading, which then arrives once, combining $mode',
		async ({ mode }) => {
			const { harness, view } = await opened(mode);
			harness.server.add(replyChat({ replies: 2, chatId: CHAT_B, transcriptViewId: VIEW_B }));
			const error = silenceConsoleError();
			const replies = holdRepliesFor(harness, CHAT_A);
			const obsoletePage = view.scroll.requestPage('earlier', 'button');
			await harness.flush();
			harness.show(CHAT_B);
			await harness.flush();
			const again = harness.show(CHAT_A);
			await harness.flush();
			const currentPage = again.scroll.requestPage('earlier', 'button');
			await harness.flush();
			const newestOnly = ordinalRange(1041 - pageSize(mode), 1040);

			expect(replies).toHaveLength(2);
			expect(again.shownOrdinals()).toEqual(newestOnly);
			expect(again.transcript.pageStates.earlier).toEqual(LOADING);

			replies[0]?.resolve();
			await harness.flush();
			await expect(obsoletePage).resolves.toBe('invalidated');

			expect(error).not.toHaveBeenCalled();
			expect(again.shownOrdinals()).toEqual(newestOnly);
			expect(again.transcript.pageStates.earlier).toEqual(LOADING);

			replies[1]?.resolve();
			await expect(currentPage).resolves.toBe('loaded');

			expect(error).not.toHaveBeenCalled();
			expect(harness.server.trail()).toHaveLength(4);
			expect(again.shownOrdinals()).toEqual(ordinalRange(1041 - 2 * pageSize(mode), 1040));
			expect(again.transcript.pageStates.earlier).toEqual(IDLE);
		},
	);

	it.each(MODES)(
		'is rejected without an error on a transcript that switches chats itself, combining $mode',
		async ({ mode }) => {
			const harness = paging(mode);
			harness.server.add(replyChat({ replies: 130, toolCalls: 3 }));
			const chat = harness.standalone();
			const error = silenceConsoleError();
			chat.activateChat(CHAT_A);
			await chat.loadMessages(CHAT_A);
			const replies = holdRepliesFor(harness, CHAT_A);
			const shown = () => shownOrdinalsOf(chat);

			const obsoletePage = chat.loadEarlierPage(CHAT_A);
			await harness.flush();
			chat.activateChat(CHAT_B);
			chat.activateChat(CHAT_A);
			const currentPage = chat.loadEarlierPage(CHAT_A);
			await harness.flush();
			const newestOnly = ordinalRange(1041 - Math.min(pageSize(mode), 100), 1040);

			expect(replies).toHaveLength(2);
			expect(shown()).toEqual(newestOnly);
			expect(chat.pageStates.earlier).toEqual(LOADING);

			replies[0]?.resolve();
			await harness.flush();
			await expect(obsoletePage).resolves.toBe('invalidated');

			expect(error).not.toHaveBeenCalled();
			expect(shown()).toEqual(newestOnly);
			expect(chat.pageStates.earlier).toEqual(LOADING);

			replies[1]?.resolve();
			await expect(currentPage).resolves.toBe('loaded');

			expect(error).not.toHaveBeenCalled();
			expect(harness.server.trail()).toEqual(
				mode === 'combined'
					? [
							newestRead(mode),
							anchorsRead(641),
							'POST combined-messages?chat=chat-a&backward&anchorsRemaining=75&cursorOrdinal=941&transcriptViewId=11111111-1111-4111-8111-111111111111',
						]
					: [newestRead(mode), rowsRead(50, 991), rowsRead(50, 991)],
			);
			expect(shown()).toEqual(ordinalRange(mode === 'combined' ? 641 : 941, 1040));
			expect(chat.pageStates.earlier).toEqual(IDLE);
		},
	);

	it.each(MODES)(
		'ignores an obsolete failure while the newer page loads on mounted panels, combining $mode',
		async ({ mode }) => {
			const { harness, view } = await opened(mode);
			harness.server.add(replyChat({ replies: 2, chatId: CHAT_B, transcriptViewId: VIEW_B }));
			silenceConsoleError();
			const replies = holdRepliesFor(harness, CHAT_A);
			const obsoletePage = view.scroll.requestPage('earlier', 'button');
			await harness.flush();
			harness.show(CHAT_B);
			await harness.flush();
			const again = harness.show(CHAT_A);
			await harness.flush();
			const currentPage = again.scroll.requestPage('earlier', 'button');
			await harness.flush();
			const newestOnly = ordinalRange(1041 - pageSize(mode), 1040);

			replies[0]?.reject(new ApiError(503, 'Synthetic outage', 'UNAVAILABLE'));
			await harness.flush();
			await obsoletePage;

			expect(again.shownOrdinals()).toEqual(newestOnly);
			expect(again.transcript.pageStates.earlier).toEqual(LOADING);

			replies[1]?.resolve();
			await currentPage;

			expect(again.shownOrdinals()).toEqual(ordinalRange(1041 - 2 * pageSize(mode), 1040));
			expect(again.transcript.pageStates.earlier).toEqual(IDLE);
		},
	);

	it.each(MODES)(
		'ignores an obsolete failure while the newer page loads on one transcript, combining $mode',
		async ({ mode }) => {
			const harness = paging(mode);
			harness.server.add(replyChat({ replies: 130, toolCalls: 3 }));
			const chat = harness.standalone();
			silenceConsoleError();
			chat.activateChat(CHAT_A);
			await chat.loadMessages(CHAT_A);
			const replies = holdRepliesFor(harness, CHAT_A);
			const shown = () => shownOrdinalsOf(chat);

			const obsoletePage = chat.loadEarlierPage(CHAT_A);
			await harness.flush();
			chat.activateChat(CHAT_B);
			chat.activateChat(CHAT_A);
			const currentPage = chat.loadEarlierPage(CHAT_A);
			await harness.flush();
			const newestOnly = ordinalRange(1041 - Math.min(pageSize(mode), 100), 1040);

			replies[0]?.reject(new ApiError(503, 'Synthetic outage', 'UNAVAILABLE'));
			await harness.flush();
			await obsoletePage;

			expect(shown()).toEqual(newestOnly);
			expect(chat.pageStates.earlier).toEqual(LOADING);

			replies[1]?.resolve();
			await currentPage;

			expect(shown()).toEqual(ordinalRange(mode === 'combined' ? 641 : 941, 1040));
			expect(chat.pageStates.earlier).toEqual(IDLE);
		},
	);
});

describe('requests the transcript readers refuse', () => {
	it.each([
		{
			name: 'a blank row view',
			request: { chatId: CHAT_A, beforeOrdinal: 50, transcriptViewId: ' ' } satisfies ChatMessagesRequest,
		},
		{
			name: 'a continuation without a view',
			request: { chatId: CHAT_A, beforeOrdinal: 50 } as ChatMessagesRequest,
		},
		{
			name: 'a zero limit',
			request: { chatId: CHAT_A, limit: 0 } as ChatMessagesRequest,
		},
		{
			name: 'a fractional limit',
			request: { chatId: CHAT_A, limit: 1.5 } as ChatMessagesRequest,
		},
		{
			name: 'a zero ordinal',
			request: {
				chatId: CHAT_A,
				beforeOrdinal: 0,
				transcriptViewId: VIEW_A,
			} as ChatMessagesRequest,
		},
		{
			name: 'a negative ordinal',
			request: {
				chatId: CHAT_A,
				beforeOrdinal: -1,
				transcriptViewId: VIEW_A,
			} as ChatMessagesRequest,
		},
		{
			name: 'activation on a continuation',
			request: {
				chatId: CHAT_A,
				beforeOrdinal: 50,
				transcriptViewId: VIEW_A,
				purpose: 'activation',
			} as unknown as ChatMessagesRequest,
		},
	])('rejects $name with 400', async ({ request }) => {
		const harness = paging('uncombined');

		harness.server.add(replyChat({ replies: 50 }));
		await expect(harness.server.readRows(request)).rejects.toMatchObject({ status: 400 });
	});

	it.each([
		{
			name: 'a blank anchor view',
			request: { chatId: CHAT_A, direction: 'backward', anchorsRemaining: 100, cursorOrdinal: 50, transcriptViewId: '' } satisfies TranscriptAnchorRequest,
		},
		{
			name: 'a negative anchor budget',
			request: {
				chatId: CHAT_A,
				direction: 'backward',
				anchorsRemaining: -1,
			} as TranscriptAnchorRequest,
		},
		{
			name: 'an anchor budget above 200',
			request: {
				chatId: CHAT_A,
				direction: 'backward',
				anchorsRemaining: 201,
			} as TranscriptAnchorRequest,
		},
		{
			name: 'a cursor without a view',
			request: {
				chatId: CHAT_A,
				direction: 'backward',
				anchorsRemaining: 100,
				cursorOrdinal: 50,
			} as TranscriptAnchorRequest,
		},
		{
			name: 'a zero backward cursor',
			request: {
				chatId: CHAT_A,
				direction: 'backward',
				anchorsRemaining: 100,
				transcriptViewId: VIEW_A,
				cursorOrdinal: 0,
			} as TranscriptAnchorRequest,
		},
		{
			name: 'a negative cursor',
			request: {
				chatId: CHAT_A,
				direction: 'forward',
				anchorsRemaining: 100,
				transcriptViewId: VIEW_A,
				cursorOrdinal: -1,
			} as TranscriptAnchorRequest,
		},
		{
			name: 'a watermark without a cursor',
			request: {
				chatId: CHAT_A,
				direction: 'backward',
				anchorsRemaining: 100,
				transcriptViewId: VIEW_A,
				watermarkOrdinal: 50,
			} as TranscriptAnchorRequest,
		},
		{
			name: 'a watermark below its cursor',
			request: {
				chatId: CHAT_A,
				direction: 'backward',
				anchorsRemaining: 100,
				transcriptViewId: VIEW_A,
				cursorOrdinal: 52,
				watermarkOrdinal: 50,
			} as TranscriptAnchorRequest,
		},
		{
			name: 'zero anchors without a watermark',
			request: {
				chatId: CHAT_A,
				direction: 'backward',
				anchorsRemaining: 0,
				transcriptViewId: VIEW_A,
				cursorOrdinal: 50,
			} as TranscriptAnchorRequest,
		},
		{
			name: 'activation on a forward read',
			request: {
				chatId: CHAT_A,
				direction: 'forward',
				anchorsRemaining: 100,
				purpose: 'activation',
			} as TranscriptAnchorRequest,
		},
		{
			name: 'activation on a backward continuation',
			request: {
				chatId: CHAT_A,
				direction: 'backward',
				anchorsRemaining: 100,
				transcriptViewId: VIEW_A,
				cursorOrdinal: 50,
				purpose: 'activation',
			} as TranscriptAnchorRequest,
		},
	])('rejects $name with 400', async ({ request }) => {
		const harness = paging('combined');

		harness.server.add(replyChat({ replies: 50 }));
		await expect(harness.server.readAnchors(request)).rejects.toMatchObject({ status: 400 });
	});
});
