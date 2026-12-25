import { describe, expect, it, vi } from 'vitest';
import {
	GarconScriptToolUseMessage,
	ToolResultMessage,
	type ChatMessage,
} from '$shared/chat-types';
import {
	CHAT_A,
	MODES,
	VIEW_A,
	anchorsRead,
	assistantReply,
	chatFromRows,
	newestRead,
	ordinalRange,
	pagingTestSetup,
	replyChat,
	rowsRead,
	userInput,
	type OpenChat,
	type SyntheticChat,
} from './transcript-paging-fixture.js';

vi.mock('$lib/api/chats.js', () => ({
	getChatMessages: vi.fn(),
	getCombinedChatMessages: vi.fn(),
}));

const paging = pagingTestSetup();
const TIME = '2026-01-01T00:00:00.000Z';
const TOOL_ID = `garcon-script:${VIEW_A}`;

function scriptPair(requestOrdinal: number): [ChatMessage, ChatMessage] {
	return [
		new GarconScriptToolUseMessage(TIME, TOOL_ID, { code: 'return 1' }, 'ordinary'),
		new ToolResultMessage(
			TIME,
			TOOL_ID,
			{
				type: 'garcon-script-result',
				requestViewId: VIEW_A,
				requestOrdinal,
				status: 'ok',
				returnKind: 'value',
				effectCount: 0,
			},
			false,
		),
	];
}

function dialogueChat(size: number, requestAt: number): SyntheticChat {
	const rows = ordinalRange(1, size).map((ordinal, index) =>
		index % 2 === 0 ? userInput(ordinal) : assistantReply(ordinal),
	);
	[rows[requestAt - 1], rows[size - 1]] = scriptPair(requestAt);
	return chatFromRows(rows);
}

function lookUp(view: OpenChat, requestOrdinal: number): Promise<string> {
	return view.transcript.loadScriptRequestWindow({
		chatId: CHAT_A,
		transcriptViewId: VIEW_A,
		toolId: TOOL_ID,
		requestOrdinal,
	});
}

const rowsBack = (...befores: number[]) => befores.map((before) => rowsRead(50, before));
const anchorsBack = (...cursors: number[]) => cursors.map((cursor) => anchorsRead(cursor));

describe('looking up a script request', () => {
	it.each([
		{ mode: 'uncombined', requestAt: 51, responses: rowsBack(251, 201, 151, 101), shownFrom: 51 },
		{
			mode: 'combined',
			requestAt: 601,
			responses: anchorsBack(1100, 1000, 900, 800, 700),
			shownFrom: 599,
		},
	] as const)(
		'pages back to the request, at most five responses per lookup, combining $mode',
		async ({ mode, requestAt, responses, shownFrom }) => {
			const harness = paging(mode);
			const size = mode === 'combined' ? 1200 : 300;
			harness.server.add(dialogueChat(size, requestAt));
			const view = harness.show(CHAT_A);
			await harness.settle();

			await expect(lookUp(view, requestAt)).resolves.toBe('loaded');

			expect(harness.server.trail()).toEqual([newestRead(mode), ...responses]);
			expect(view.shownOrdinals()).toEqual(ordinalRange(shownFrom, size));
			expect(view.shownOrdinals()).toContain(requestAt);
		},
	);

	it.each([
		{
			mode: 'uncombined',
			requestAt: 100,
			responses: rowsBack(351, 301, 251, 201, 151),
			shownFrom: 101,
		},
		{
			mode: 'combined',
			requestAt: 590,
			responses: anchorsBack(1100, 1000, 900, 800, 700),
			shownFrom: 600,
		},
	] as const)(
		'stops after five responses and keeps what they loaded, combining $mode',
		async ({ mode, requestAt, responses, shownFrom }) => {
			const harness = paging(mode);
			const size = mode === 'combined' ? 1200 : 400;
			harness.server.add(dialogueChat(size, requestAt));
			const view = harness.show(CHAT_A);
			await harness.settle();

			await expect(lookUp(view, requestAt)).resolves.toBe('cap-reached');

			expect(harness.server.trail()).toEqual([newestRead(mode), ...responses]);
			expect(view.shownOrdinals()).toEqual(ordinalRange(shownFrom, size));
			expect(view.shownOrdinals()).not.toContain(requestAt);
		},
	);

	it.each(MODES)(
		'shows a request that is already loaded without a request, combining $mode',
		async ({ mode }) => {
			const harness = paging(mode);
			const rows = replyChat({ replies: 130, toolCalls: 3 }).rows;
			[rows[969], rows[1038]] = scriptPair(970);
			harness.server.add(chatFromRows(rows));
			const view = harness.show(CHAT_A);
			await harness.settle();
			await view.panel.navigateToTranscriptRow(
				{ chatId: CHAT_A, transcriptViewId: VIEW_A, ordinal: 1010 },
				new AbortController().signal,
				() => true,
			);
			await harness.settle();
			await harness.registry.loadChatSnapshot(CHAT_A);
			await harness.settle();
			const loaded = view.loadedOrdinals();
			expect(loaded).toContain(970);

			await expect(lookUp(view, 970)).resolves.toBe('loaded');

			expect(harness.server.trail()).toHaveLength(3);
			expect(view.shownOrdinals()).toEqual(loaded);
			expect(view.readingPosition()).toEqual({ top: 1001, bottom: 1010, atEnd: false });
		},
	);
});
