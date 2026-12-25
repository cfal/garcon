import { describe, expect, it, vi } from 'vitest';
import { GarconScriptToolUseMessage, ToolResultMessage } from '$shared/chat-types';
import {
	CHAT_A, VIEW_A, MODES, assistantReply, chatFromRows, newestRead,
	ordinalRange, pagingTestSetup, replyChat,
} from './transcript-paging-fixture.js';

vi.mock('$lib/api/chats.js', () => ({
	getChatMessages: vi.fn(),
	getCombinedChatMessages: vi.fn(),
}));

const paging = pagingTestSetup();

describe('regrouping a mounted transcript', () => {
	it.each(['bottom', 'message'])('keeps the chosen %s after a delayed regroup restore', async destination => {
		const h = paging('combined');
		h.server.add(replyChat({ replies: 130 }));
		const view = h.show(CHAT_A);
		await h.settle();
		view.scrollUpBy(15);
		await h.settle();
		const before = view.readingPosition();
		expect(before.atEnd).toBe(false);
		const held = Promise.withResolvers<void>();
		h.server.beforeReply = () => held.promise;
		const refresh = h.registry.loadChatSnapshot(CHAT_A);
		await h.flush();
		h.registry.setCombineMessages(false);
		await h.flush();
		if (destination === 'bottom') await view.scroll.scrollToLatestAndFill();
		else await view.scroll.jumpToMessageRow({ chatId: CHAT_A, transcriptViewId: VIEW_A, rowId: `${VIEW_A}:222` });
		const chosen = view.readingPosition();
		expect(chosen).not.toEqual(before);
		held.resolve();
		await refresh;
		await h.settle();
		expect(view.readingPosition()).toEqual(chosen);
		expect(view.scroll.isPinnedToBottom).toBe(destination === 'bottom');
	});

	it('respects scrolling during a held refresh after regrouping', async () => {
		const h = paging('combined');
		h.server.add(replyChat({ replies: 130, toolCalls: 0 }));
		const view = h.show(CHAT_A);
		await h.settle();
		const held = Promise.withResolvers<void>();
		h.server.beforeReply = () => held.promise;
		const refresh = h.registry.loadChatSnapshot(CHAT_A);
		await h.flush();
		h.registry.setCombineMessages(false);
		await h.flush();
		view.scrollUpBy(15);
		const position = view.readingPosition();
		expect(position.atEnd).toBe(false);
		held.resolve();
		await refresh;
		await h.settle();
		expect(view.scroll.isPinnedToBottom).toBe(false);
		expect(view.readingPosition()).toEqual(position);
	});

	it('continues filling a tall window when jumping to the end during an uncombined read', async () => {
		const h = paging('combined');
		h.server.add(replyChat({ replies: 260 }));
		const view = h.show(CHAT_A, { viewportHeightPx: 9000 });
		await h.flush();
		expect(view.loadedOrdinals()).toHaveLength(100);
		const held = Promise.withResolvers<void>();
		h.server.beforeReply = () => held.promise;
		h.registry.setCombineMessages(false);
		await h.flush();
		expect(view.transcript.isPageLoading('earlier')).toBe(true);
		await view.scroll.scrollToLatestAndFill();
		held.resolve();
		await h.settle();
		expect(view.shownOrdinals()).toEqual(ordinalRange(271, 520));
		expect(view.readingPosition().atEnd).toBe(true);
	});

	it('keeps a manual earlier page when jumping to the live end', async () => {
		const h = paging('combined');
		h.server.add(replyChat({ replies: 130 }));
		const view = h.show(CHAT_A);
		await h.settle();
		const held = Promise.withResolvers<void>();
		h.server.beforeReply = () => held.promise;
		const earlier = view.scroll.requestPage('earlier', 'button');
		await h.flush();
		await view.scroll.scrollToLatestAndFill();
		held.resolve();
		await expect(earlier).resolves.toBe('loaded');
		await h.settle();
		expect(view.loadedOrdinals()).toEqual(ordinalRange(61, 260));
	});

	it('keeps a pinned anchor top-up when a send scrolls to the live end', async () => {
		const h = paging('uncombined');
		h.server.add(replyChat({ replies: 130 }));
		const view = h.show(CHAT_A);
		await h.settle();
		const held = Promise.withResolvers<void>();
		h.server.beforeReply = () => held.promise;
		h.registry.setCombineMessages(true);
		await h.flush();
		expect(h.server.trail()).toHaveLength(2);
		h.server.freezeWaitingReplies();
		const arrival = h.arrive(CHAT_A, [assistantReply(131)]);
		await view.scroll.scrollToLatestAndFill();
		held.resolve();
		await arrival;
		await h.settle();
		expect(h.server.trail()).toHaveLength(2);
		expect(view.loadedOrdinals()).toEqual(ordinalRange(161, 261));
		expect(view.readingPosition().atEnd).toBe(true);
	});

	it.each([0, 3])('tops up only missing anchors with %i tools per reply', async toolCalls => {
		const h = paging('uncombined');
		h.server.add(replyChat({ replies: 130, toolCalls }));
		const view = h.show(CHAT_A);
		await h.settle();
		const end = view.readingPosition();
		h.registry.setCombineMessages(true);
		await h.settle();
		expect(view.loadedOrdinals()).toHaveLength(100 * (1 + toolCalls));
		expect(view.readingPosition()).toEqual(end);
		const continuation = toolCalls === 0
			? 'POST combined-messages?chat=chat-a&backward&anchorsRemaining=50&cursorOrdinal=211'
			: 'POST combined-messages?chat=chat-a&backward&anchorsRemaining=87&cursorOrdinal=991';
		expect(h.server.trail()).toEqual([newestRead('uncombined'), `${continuation}&transcriptViewId=${VIEW_A}`]);
		h.registry.setCombineMessages(false);
		await h.settle();
		expect(view.shownOrdinals()).toEqual(view.loadedOrdinals());
		expect(view.readingPosition()).toEqual(end);
		h.registry.setCombineMessages(true);
		await h.settle();
		expect(h.server.trail()).toHaveLength(2);
	});

	it.each(['start', 'reading'] as const)('keeps the %s position with hidden rows', async place => {
		const h = paging('combined');
		h.server.add(replyChat({ replies: 130, toolCalls: 3, hiddenRows: 2 }));
		const view = h.show(CHAT_A);
		await h.settle();
		if (place === 'start') await view.scroll.scrollToTop();
		else view.scrollUpBy(40);
		await h.settle();
		const position = view.readingPosition();
		expect(position.atEnd).toBe(false);
		const reads = h.server.trail();
		for (const enabled of [false, true, false]) {
			h.registry.setCombineMessages(enabled);
			await h.settle();
			expect(view.readingPosition()).toEqual(position);
			expect(h.server.trail()).toEqual(reads);
		}
	});

	it('targets the summary of a newly grouped tool instead of expanding it', async () => {
		const h = paging('uncombined');
		h.server.add(replyChat({ replies: 130, toolCalls: 3 }));
		const view = h.show(CHAT_A);
		await h.settle();
		view.scrollUpBy(12);
		await h.flush();
		const position = view.readingPosition();
		const jump = vi.spyOn(view.viewport, 'scrollToTarget');
		h.registry.setCombineMessages(true);
		await h.settle();
		expect(jump).toHaveBeenCalledWith(
			{ kind: 'presentation-row', fromRow: true, id: `${VIEW_A}:${position.top}` },
			{ viewportOffset: 0 },
		);
		expect(view.readingPosition()).toEqual(position);
	});

	it.each(MODES)('restarts an unfinished $mode activation and ignores the late failure', async ({ mode }) => {
		const h = paging(mode);
		h.server.add(replyChat({ replies: 130, toolCalls: 0 }));
		const held = Promise.withResolvers<void>();
		h.server.beforeReply = () => held.promise;
		const view = h.show(CHAT_A);
		await h.flush();
		h.server.beforeReply = null;
		h.registry.setCombineMessages(mode !== 'combined');
		await h.flush();
		expect(view.transcript.loadStatus).toBe('loaded');
		held.reject(new Error('obsolete activation'));
		await h.settle();
		expect(view.transcript.loadError).toBeNull();
		expect(h.server.trail()).toEqual([newestRead(mode), newestRead(mode === 'combined' ? 'uncombined' : 'combined')]);
	});

	it.each(['earlier', 'later'] as const)('retires a pending %s read across rapid changes', async direction => {
		const h = paging('combined');
		h.server.add(replyChat({ replies: 300, toolCalls: 0 }));
		const view = h.show(CHAT_A);
		await h.settle();
		if (direction === 'later') await view.scroll.scrollToTop();
		await h.settle();
		const held = Promise.withResolvers<void>();
		h.server.beforeReply = () => held.promise;
		const pending = view.scroll.requestPage(direction, 'button');
		await h.flush();
		expect(view.transcript.isPageLoading(direction)).toBe(true);
		const position = view.readingPosition();
		const rows = view.loadedOrdinals();
		h.server.beforeReply = null;
		for (const enabled of [false, true, false]) h.registry.setCombineMessages(enabled);
		if (direction === 'earlier') held.resolve();
		else held.reject(new Error('obsolete page'));
		await expect(pending).resolves.toBe('invalidated');
		await h.settle();
		expect(view.loadedOrdinals()).toEqual(rows);
		expect(view.readingPosition()).toEqual(position);
		expect(view.transcript.pageStates[direction].status).toBe('idle');
	});

	it('ignores a rejected raw read after returning to the original mode', async () => {
		const h = paging('uncombined');
		h.server.add(replyChat({ replies: 130, toolCalls: 0 }));
		const view = h.show(CHAT_A);
		await h.settle();
		const error = vi.spyOn(console, 'error').mockImplementation(() => {});
		const held = Promise.withResolvers<void>();
		h.server.beforeReply = () => held.promise;
		const pending = view.scroll.requestPage('earlier', 'button');
		await h.flush();
		h.registry.setCombineMessages(true);
		h.registry.setCombineMessages(false);
		held.reject(new Error('obsolete raw page'));
		await expect(pending).resolves.toBe('invalidated');
		await h.settle();
		expect(error).not.toHaveBeenCalled();
		expect(view.transcript.pageStates.earlier.status).toBe('idle');
		expect(view.loadedOrdinals()).toEqual(ordinalRange(211, 260));
	});

	it('retries a failed open with the new policy when the transcript is missing', async () => {
		const h = paging('uncombined');
		h.server.add(replyChat({ replies: 130, toolCalls: 0 }));
		vi.spyOn(console, 'error').mockImplementation(() => {});
		h.server.beforeReply = () => { throw new Error('failed open'); };
		const view = h.show(CHAT_A);
		await h.settle();
		expect(view.transcript.loadStatus).toBe('error');
		h.server.beforeReply = null;
		h.registry.setCombineMessages(true);
		await h.settle();
		expect(view.transcript.loadStatus).toBe('loaded');
		expect(view.transcript.loadError).toBeNull();
		expect(h.server.trail()).toEqual([newestRead('uncombined'), newestRead('combined')]);
		expect(view.shownOrdinals()).toEqual(ordinalRange(161, 260));
	});

	it('clears a failed page without losing the loaded interval', async () => {
		const h = paging('combined');
		h.server.add(replyChat({ replies: 130, toolCalls: 3 }));
		const view = h.show(CHAT_A);
		await h.settle();
		const rows = view.loadedOrdinals();
		vi.spyOn(console, 'error').mockImplementation(() => {});
		h.server.beforeReply = () => { throw new Error('failed'); };
		await expect(view.scroll.requestPage('earlier', 'button')).resolves.toBe('failed');
		h.registry.setCombineMessages(false);
		await h.settle();
		expect(view.transcript.pageStates.earlier.status).toBe('idle');
		expect(view.shownOrdinals()).toEqual(rows);
		expect(h.server.trail()).toHaveLength(2);
	});

	it('cancels an in-flight script lookup without spending more responses', async () => {
		const h = paging('combined');
		const time = '2026-01-01T00:00:00.000Z';
		const toolId = 'garcon-script:synthetic';
		h.server.add(chatFromRows([
			new GarconScriptToolUseMessage(time, toolId, { code: 'return 1' }, 'ordinary'),
			...ordinalRange(2, 301).map(n => assistantReply(n)),
			new ToolResultMessage(time, toolId, {
				type: 'garcon-script-result', requestViewId: VIEW_A, requestOrdinal: 1,
				status: 'ok', returnKind: 'value', effectCount: 0,
			}, false),
		]));
		const view = h.show(CHAT_A);
		await h.settle();
		const held = Promise.withResolvers<void>();
		h.server.beforeReply = () => held.promise;
		const lookup = view.transcript.loadScriptRequestWindow({
			chatId: CHAT_A, transcriptViewId: VIEW_A, toolId, requestOrdinal: 1,
		});
		await h.flush();
		expect(view.transcript.isPageLoading('earlier')).toBe(true);
		h.registry.setCombineMessages(false);
		held.resolve();
		await expect(lookup).resolves.toBe('cancelled');
		expect(h.server.trail()).toHaveLength(2);
	});
});
