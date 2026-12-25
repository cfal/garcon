import { describe, expect, it, vi } from 'vitest';
import {
	CHAT_A,
	MODES,
	anchorsRead,
	assistantProgress,
	assistantReply,
	chatFromRows,
	newestRead,
	ordinalRange,
	pagingTestSetup,
	presentedOrdinals,
	replyChat,
	rowsPerReply,
	rowsRead,
	userInput,
} from './transcript-paging-fixture.js';

vi.mock('$lib/api/chats.js', () => ({
	getChatMessages: vi.fn(),
	getCombinedChatMessages: vi.fn(),
}));

const paging = pagingTestSetup();
const ACTIVATION = {
	uncombined: 'GET messages?chat=chat-a&limit=50&purpose=activation',
	combined: 'POST combined-messages?chat=chat-a&backward&anchorsRemaining=100&purpose=activation',
} as const;

const SHAPES = [
	{ shape: 'without tool calls', toolCalls: 0, anchorsPerPage: 100 },
	{ shape: 'with 3 tool calls per reply', toolCalls: 3, anchorsPerPage: 400 },
	{ shape: 'with 15 tool calls per reply', toolCalls: 15, anchorsPerPage: 1600 },
	{ shape: 'with 40 tool calls per reply', toolCalls: 40, anchorsPerPage: 4100 },
] as const;

const cases = SHAPES.flatMap((shape) => MODES.map(({ mode }) => ({ ...shape, mode })));

describe('rows loaded on opening a chat and per page', () => {
	it.each(cases)('$shape, combining $mode', async ({ toolCalls, anchorsPerPage, mode }) => {
		const harness = paging(mode);
		harness.server.add(replyChat({ replies: 130, toolCalls }));
		const head = 130 * rowsPerReply(toolCalls);
		const size = mode === 'combined' ? anchorsPerPage : 50;
		const earlierPage =
			mode === 'combined' ? anchorsRead(head - size + 1) : rowsRead(50, head - size + 1);

		const view = harness.show(CHAT_A);
		await harness.settle();

		expect(harness.server.trail()).toEqual([newestRead(mode)]);
		expect(view.shownOrdinals()).toEqual(ordinalRange(head - size + 1, head));
		expect(view.readingPosition()).toEqual({ top: head - 9, bottom: head, atEnd: true });

		await expect(view.scroll.requestPage('earlier', 'button')).resolves.toBe('loaded');

		expect(harness.server.trail()).toEqual([newestRead(mode), earlierPage]);
		expect(view.shownOrdinals()).toEqual(ordinalRange(head - 2 * size + 1, head));
	});
});

describe('assistant progress anchors', () => {
	it('count toward the combined budget on opening and on an earlier page', async () => {
		const harness = paging('combined');
		const rows = Array.from({ length: 450 }, (_, index) => {
			const ordinal = index + 1;
			return index % 3 === 0
				? userInput(ordinal)
				: index % 3 === 1
					? assistantReply(ordinal)
					: assistantProgress(ordinal);
		});
		harness.server.add(chatFromRows(rows));
		const view = harness.show(CHAT_A);
		await harness.settle();

		expect(harness.server.trail()).toEqual([newestRead('combined')]);
		expect(view.shownOrdinals()).toEqual(ordinalRange(351, 450));

		await expect(view.scroll.requestPage('earlier', 'button')).resolves.toBe('loaded');

		expect(harness.server.trail()).toEqual([newestRead('combined'), anchorsRead(351)]);
		expect(view.shownOrdinals()).toEqual(ordinalRange(251, 450));
	});
});

describe('rows the server leaves out of a page', () => {
	it.each(MODES)(
		'cost bounded requests until 50 rows are visible, combining $mode',
		async ({ mode }) => {
			const harness = paging(mode);
			const chat = harness.server.add(replyChat({ replies: 130, toolCalls: 3, hiddenRows: 2 }));
			const onOpenSize = mode === 'combined' ? 400 : 50;

			const view = harness.show(CHAT_A);
			await harness.settle();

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
			expect(view.shownOrdinals()).toEqual(
				presentedOrdinals(chat, mode === 'combined' ? 801 : 1237),
			);
			expect(view.shownOrdinals()).toHaveLength(onOpenSize);
			expect(new Set(view.shownOrdinals()).size).toBe(onOpenSize);

			const openRequestCount = harness.server.requests().length;
			await expect(view.scroll.requestPage('earlier', 'button')).resolves.toBe('loaded');

			if (mode === 'combined') {
				expect(harness.server.trail()).toEqual([newestRead(mode), anchorsRead(799)]);
			} else {
				const requests = harness.server.requests().slice(openRequestCount);
				expect(requests[0]).toMatchObject({
					endpoint: 'rows',
					limit: 50,
					beforeOrdinal: 1237,
				});
				expect(requests.length).toBeLessThanOrEqual(10);
				expect(
					requests.every((note) => note.endpoint === 'rows' && note.limit > 0 && note.limit <= 50),
				).toBe(true);
			}
			expect(view.shownOrdinals()).toEqual(
				presentedOrdinals(chat, mode === 'combined' ? 301 : 1175),
			);
			expect(view.shownOrdinals()).toHaveLength(2 * onOpenSize);
			expect(new Set(view.shownOrdinals()).size).toBe(2 * onOpenSize);
		},
	);
});

describe('the activation read that follows opening a chat', () => {
	it.each(MODES)('adds one request and no rows, combining $mode', async ({ mode }) => {
		const harness = paging(mode);
		harness.server.add(replyChat({ replies: 130, toolCalls: 3 }));
		const view = harness.show(CHAT_A);
		await harness.settle();
		const shown = view.shownOrdinals();

		await harness.registry.loadChatSnapshot(CHAT_A, { minimumLimit: 50, purpose: 'activation' });
		await harness.settle();

		expect(harness.server.trail()).toEqual([newestRead(mode), ACTIVATION[mode]]);
		expect(view.shownOrdinals()).toEqual(shown);
		expect(view.readingPosition()).toEqual({ top: 1031, bottom: 1040, atEnd: true });
	});
});
