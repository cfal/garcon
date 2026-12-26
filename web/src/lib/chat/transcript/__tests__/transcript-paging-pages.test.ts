import { describe, expect, it, vi } from 'vitest';
import {
	CHAT_A,
	MODES,
	activationRead,
	anchorsRead,
	assistantProgress,
	assistantReply,
	chatFromRows,
	newestRead,
	ordinalRange,
	pagingTestSetup,
	replyChat,
	rowsPerReply,
	rowsRead,
	userInput,
} from './transcript-paging-fixture.js';

const { paging, opened } = pagingTestSetup();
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

describe('the activation read that follows opening a chat', () => {
	it.each(MODES)('adds one request and no rows, combining $mode', async ({ mode }) => {
		const { harness, view } = await opened(mode);
		const shown = view.shownOrdinals();

		await harness.registry.loadChatSnapshot(CHAT_A, { minimumLimit: 50, purpose: 'activation' });
		await harness.settle();

		expect(harness.server.trail()).toEqual([newestRead(mode), activationRead(mode)]);
		expect(view.shownOrdinals()).toEqual(shown);
		expect(view.readingPosition()).toEqual({ top: 1031, bottom: 1040, atEnd: true });
	});
});
