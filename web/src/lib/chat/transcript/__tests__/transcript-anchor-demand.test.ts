import { describe, expect, it, vi } from 'vitest';
import {
	AgentSwitchMessage,
	AssistantMessage,
	BashToolUseMessage,
	GarconScriptToolUseMessage,
	ToolResultMessage,
	UserMessage,
} from '$shared/chat-types';
import type { TranscriptMessage } from '$shared/chat-view';
import type { ChatDisplayRow } from '../transcript-row-projection.js';
import type { TranscriptPageLoadResult } from '../transcript-page-progress.js';
import {
	parseTranscriptAnchorResponse,
	type TranscriptAnchorPage,
	type TranscriptAnchorRequest,
} from '$shared/transcript-anchor-page';
import { getCombinedChatMessages } from '$lib/api/chats.js';
import { ApiError } from '$lib/api/client.js';
import { loadScriptRequestPages } from '../script-request-pages.js';
import { transcriptPagingPolicy } from '../transcript-paging-policy.js';
import {
	countTranscriptAnchors,
	loadTranscriptPageDemand,
	planTranscriptPage,
} from '../transcript-page-demand.js';

vi.mock('$lib/api/chats.js', () => ({ getCombinedChatMessages: vi.fn() }));

const loadPage = vi.mocked(getCombinedChatMessages);
const time = '2026-01-01T00:00:00.000Z';
const request: TranscriptAnchorRequest = {
	chatId: 'synthetic-chat',
	direction: 'backward',
	anchorsRemaining: 100,
};
function chunk(overrides: Partial<TranscriptAnchorPage> = {}): TranscriptAnchorPage {
	return {
		chatId: request.chatId,
		transcriptViewId: 'synthetic-view',
		direction: 'backward',
		historyState: { kind: 'complete' },
		watermarkOrdinal: 1000,
		lastOrdinal: 1000,
		startOrdinal: 801,
		endOrdinal: 1001,
		anchorsRemaining: 99,
		pageStatus: 'partial',
		messages: [{ ordinal: 1000, message: new AssistantMessage(time, 'Synthetic answer') }],
		resendCandidates: [],
		...overrides,
	};
}

function pages(...responses: TranscriptAnchorPage[]) {
	loadPage.mockReset().mockImplementation(async input => {
		const response = responses.shift();
		if (!response) throw new Error('Unexpected combined-history request');
		return parseTranscriptAnchorResponse(input, JSON.parse(JSON.stringify(response)));
	});
}

describe('anchor first-install demand', () => {
	it('returns a hidden edge chunk to the loader before spending another response', async () => {
		pages(chunk({ messages: [], anchorsRemaining: 100 }));
		const result = await loadTranscriptPageDemand({
			request: planTranscriptPage(transcriptPagingPolicy(true), {
				chatId: request.chatId,
				direction: 'backward',
				transcriptViewId: 'synthetic-view',
				cursorOrdinal: 1001,
			}),
			isCurrent: () => true,
		});
		expect(result).toMatchObject({
			kind: 'complete',
			page: { messages: [], nextBeforeOrdinal: 801 },
			finalChunk: { pageStatus: 'partial', anchorsRemaining: 100 },
		});
		expect(loadPage).toHaveBeenCalledTimes(1);
	});

	it('installs a wide terminal response whole without coalescing another request', async () => {
		const page = chunk({ startOrdinal: 1, pageStatus: 'exhausted', messages: [
			...Array.from({ length: 999 }, (_, i) => ({ ordinal: i + 1, message: new BashToolUseMessage(time, `tool-${i}`, 'true') })),
			{ ordinal: 1000, message: new AssistantMessage(time, 'answer') },
		] });
		loadPage.mockReset().mockResolvedValue(page);
		const result = await loadTranscriptPageDemand({ request, isCurrent: () => true, isDisjoint: () => true });
		expect(result).toMatchObject({ kind: 'complete', page: { messages: page.messages }, finalChunk: { pageStatus: 'exhausted' } });
		expect(loadPage).toHaveBeenCalledTimes(1);
	});

	it('counts the entire hidden prefix for disjoint coalescing without stopping hidden-only progress', async () => {
		loadPage.mockReset()
			.mockResolvedValueOnce(chunk({ startOrdinal: 400, messages: [], anchorsRemaining: 100 }))
			.mockResolvedValueOnce(chunk({ startOrdinal: 399, endOrdinal: 400,
				messages: [{ ordinal: 399, message: new AssistantMessage(time, 'answer') }] }));
		const result = await loadTranscriptPageDemand({ request, isCurrent: () => true, isDisjoint: () => true });
		expect(result).toMatchObject({ kind: 'complete', page: { nextBeforeOrdinal: 399, lastOrdinal: 1000 } });
		expect(loadPage).toHaveBeenCalledTimes(2);
	});
	it('resolves after first public chunk rather than accumulating the logical demand', async () => {
		pages(chunk());
		const result = await loadTranscriptPageDemand({ request, isCurrent: () => true });
		expect(result.kind).toBe('complete');
		expect(loadPage).toHaveBeenCalledTimes(1);
	});

	it.each(['backward', 'forward'] as const)(
		'accumulates hidden-only %s navigation and preserves first metadata',
		async (direction) => {
			const backward = direction === 'backward';
			const first = chunk({
				direction,
				startOrdinal: backward ? 801 : 1,
				endOrdinal: backward ? 1001 : 201,
				messages: [],
				anchorsRemaining: 100,
				resendCandidates: backward ? [{ ordinal: 600, content: 'Synthetic pending input', attachmentNames: [] }] : [],
			});
			const second = chunk({
				direction,
				startOrdinal: backward ? 601 : 201,
				endOrdinal: backward ? 801 : 401,
				lastOrdinal: 1001,
				messages: [
					{
						ordinal: backward ? 800 : 201,
						message: new AssistantMessage(time, 'Synthetic answer'),
					},
				],
			});
			pages(first, second);
			const result = await loadTranscriptPageDemand({
				request: { ...request, direction },
				isCurrent: () => true,
			});
			expect(result).toMatchObject({
				kind: 'complete',
				page: { lastOrdinal: 1000, messages: second.messages, resendCandidates: first.resendCandidates,
					pageNewestOrdinal: backward ? 1000 : 400, nextBeforeOrdinal: backward ? 601 : null },
				finalChunk: second,
			});
			expect(loadPage.mock.calls[1]?.[0]).toEqual({
				chatId: request.chatId,
				transcriptViewId: 'synthetic-view',
				direction,
				watermarkOrdinal: 1000,
				anchorsRemaining: 100,
				cursorOrdinal: backward ? 801 : 200,
			});
		},
	);

	it('bridges a small public disjoint chunk before installing', async () => {
		pages(
			chunk({ startOrdinal: 1000 }),
			chunk({ startOrdinal: 800, endOrdinal: 1000, messages: [], lastOrdinal: 1005 }),
		);
		const result = await loadTranscriptPageDemand({
			request,
			isCurrent: () => true,
			isDisjoint: (page) => (page.nextBeforeOrdinal ?? 1) > 900,
		});
		expect(result).toMatchObject({
			kind: 'complete',
			page: { nextBeforeOrdinal: 800, pageNewestOrdinal: 1000, lastOrdinal: 1000 },
		});
		expect(loadPage).toHaveBeenCalledTimes(2);
	});

	it('stops disjoint coalescing at its local span target and installs all-hidden terminal history', async () => {
		pages(chunk());
		await loadTranscriptPageDemand({
			request,
			isCurrent: () => true,
			isDisjoint: () => true,
		});
		expect(loadPage).toHaveBeenCalledTimes(1);
		const empty = chunk({
			startOrdinal: 1,
			endOrdinal: 1,
			lastOrdinal: 0,
			watermarkOrdinal: 0,
			messages: [],
			pageStatus: 'exhausted',
			anchorsRemaining: 100,
		});
		pages(empty);
		expect(
			await loadTranscriptPageDemand({
				request,
				isCurrent: () => true,
			}),
		).toMatchObject({
			kind: 'complete',
			page: { messages: [], pageNewestOrdinal: 0, nextBeforeOrdinal: null },
		});
	});

	it.each(['success', 'TRANSCRIPT_CURSOR_AHEAD', 'STALE_TRANSCRIPT_VIEW', 'network'] as const)(
		'discards a %s response when superseded during transport', async outcome => {
			const response = Promise.withResolvers<TranscriptAnchorPage>();
			loadPage.mockReset().mockReturnValue(response.promise);
			let current = true;
			const pending = loadTranscriptPageDemand({ request, isCurrent: () => current });
			expect(loadPage).toHaveBeenCalledExactlyOnceWith(request);
			current = false;
			if (outcome === 'success') response.resolve(chunk());
			else if (outcome === 'network') response.reject(new Error('Synthetic network failure'));
			else response.reject(new ApiError(409, 'Synthetic conflict', outcome));
			expect(await pending).toEqual({ kind: 'invalidated' });
		},
	);

	it('subtracts only canonical anchors strictly below the fetched start', () => {
		const entries: TranscriptMessage[] = [
			{ ordinal: 1, message: new UserMessage(time, 'Synthetic input') },
			{ ordinal: 2, message: new BashToolUseMessage(time, 'synthetic-tool', 'true') },
			{ ordinal: 3, message: new AssistantMessage(time, 'Synthetic answer') },
			{ ordinal: 4, message: new UserMessage(time, 'Synthetic live input') },
		];
		expect(countTranscriptAnchors(entries, 3)).toBe(1);
		expect(countTranscriptAnchors(entries)).toBe(3);
	});
});

describe('Garcon Script orphan request loading', () => {
	const view = '3502b645-222b-49d2-ac39-1c91f9fb1174';
	const toolId = 'garcon-script:3502b645-222b-49d2-ac39-1c91f9fb1174';
	const target = { chatId: 'synthetic-chat', transcriptViewId: view, toolId, requestOrdinal: 5 };
	const request = (ordinal = 5, id = toolId) =>
		({ ordinal, message: new GarconScriptToolUseMessage(time, id, { code: 'return 1' }, 'ordinary') });
	const filler = (ordinal: number): TranscriptMessage => ({
		ordinal, message: new AssistantMessage(time, `Synthetic ${ordinal}`),
	});
	const result = (ordinal = 20, overrides: Record<string, unknown> = {}): TranscriptMessage => ({
		ordinal,
		message: new ToolResultMessage(time, toolId, {
			type: 'garcon-script-result',
			requestViewId: view,
			requestOrdinal: 5,
			status: 'ok',
			returnKind: 'value',
			effectCount: 0,
			...overrides,
		}, false),
	});
	const agentSwitch = (ordinal: number): TranscriptMessage => ({
		ordinal,
		message: new AgentSwitchMessage(time, 'codex', 'claude'),
	});

	interface ScriptHostOptions {
		view?: string;
		chat?: string;
		nextBefore?: number;
		visibleCount?: number;
		buffered?: boolean;
		result?: TranscriptPageLoadResult;
		stall?: boolean;
		rawCost?: number;
		onLoad?: (host: ScriptHost) => void;
		apply?: (host: ScriptHost, page: TranscriptMessage[]) => TranscriptPageLoadResult;
		visibleRows?: (entries: readonly TranscriptMessage[], rows: ChatDisplayRow[]) => ChatDisplayRow[];
	}

	interface ScriptHost {
		entries(): readonly TranscriptMessage[];
		visibleRows(): readonly ChatDisplayRow[];
		nextBeforeOrdinal(): number | null;
		hasEarlierMessages(): boolean;
		hasBufferedRows(): boolean;
		revealEarlierRows(): boolean;
		currentIdentity(): { readonly chatId: string; readonly transcriptViewId: string; readonly surfaceRevision?: number } | null;
		loadEarlierPage(options: {
			applicationGate?: () => Promise<'apply' | 'invalidated'>;
			rawFetchBudget: { remaining: number };
			targetOrdinal?: number;
		}): Promise<TranscriptPageLoadResult>;
		readonly calls: number;
		readonly rawConsumed: number;
		readonly reveals: number;
		setIdentity(identity: { chatId: string; transcriptViewId: string; surfaceRevision?: number }): void;
		setEntries(entries: TranscriptMessage[], nextBefore: number | null): void;
	}

	function host(
		pages: TranscriptMessage[][],
		options: ScriptHostOptions = {},
	): ScriptHost {
		let entries: TranscriptMessage[] = [result(), filler(21)];
		let nextBeforeOrdinal: number | null = options.nextBefore ?? 20;
		let visibleCount = options.visibleCount ?? Infinity;
		let identity = {
			chatId: options.chat ?? 'synthetic-chat',
			transcriptViewId: options.view ?? view,
			surfaceRevision: 0,
		};
		let calls = 0;
		let rawConsumed = 0;
		let reveals = 0;
		const visibleEntries = () =>
			Number.isFinite(visibleCount) ? entries.slice(-visibleCount) : entries;
		const rowsFor = (source: readonly TranscriptMessage[]): ChatDisplayRow[] =>
			source.map((entry) => ({
				kind: 'message' as const,
				id: `${identity.transcriptViewId}:${entry.ordinal}`,
				ordinal: entry.ordinal,
				message: entry.message,
			}));
		const reader: ScriptHost = {
			entries: () => entries,
			visibleRows: () => {
				const rows = rowsFor(visibleEntries());
				return options.visibleRows ? options.visibleRows(entries, rows) : rows;
			},
			nextBeforeOrdinal: () => nextBeforeOrdinal,
			hasEarlierMessages: () => nextBeforeOrdinal !== null,
			hasBufferedRows: () => Boolean(options.buffered) && visibleEntries().length < entries.length,
			revealEarlierRows: () => {
				if (!options.buffered) return false;
				reveals += 1;
				const before = visibleEntries().length;
				visibleCount = Math.min(
					entries.length,
					(Number.isFinite(visibleCount) ? visibleCount : entries.length) + 10,
				);
				return visibleEntries().length > before;
			},
			currentIdentity: () => identity,
			loadEarlierPage: async (loadOptions) => {
				calls += 1;
				options.onLoad?.(reader);
				if (options.stall) return 'loaded';
				const cost = options.rawCost ?? 1;
				const consumed = Math.min(cost, loadOptions.rawFetchBudget.remaining);
				loadOptions.rawFetchBudget.remaining -= consumed;
				rawConsumed += consumed;
				if (consumed < cost) return 'exhausted';
				if (options.result && options.result !== 'loaded') return options.result;
				const page = pages.shift();
				if (!page) return 'exhausted';
				if (options.apply) return options.apply(reader, page);
				entries = [...page, ...entries];
				nextBeforeOrdinal = page[0] ? page[0].ordinal : null;
				return 'loaded';
			},
			get calls() { return calls; },
			get rawConsumed() { return rawConsumed; },
			get reveals() { return reveals; },
			setIdentity: (next) => { identity = { ...identity, ...next }; },
			setEntries: (nextEntries, nextBefore) => {
				entries = nextEntries;
				nextBeforeOrdinal = nextBefore;
			},
		};
		return reader;
	}

	it('merges a request found on the fifth raw response', async () => {
		const pages = [
			[filler(18), filler(19)],
			[filler(16), filler(17)],
			[filler(14), filler(15)],
			[filler(12), filler(13)],
			[request(), filler(11)],
		];
		const reader = host(pages);
		await expect(loadScriptRequestPages(target, reader)).resolves.toBe('loaded');
		expect(reader.calls).toBe(5);
		expect(reader.rawConsumed).toBe(5);
	});

	it('reports cap-reached at the cap instead of issuing a sixth raw response', async () => {
		const pages = [
			[filler(18), filler(19)],
			[filler(16), filler(17)],
			[filler(14), filler(15)],
			[filler(12), filler(13)],
			[filler(10), filler(11)],
			[request(), filler(9)],
		];
		const reader = host(pages);
		await expect(loadScriptRequestPages(target, reader)).resolves.toBe('cap-reached');
		expect(reader.calls).toBe(5);
		expect(reader.rawConsumed).toBe(5);
		expect(reader.entries().some((entry) => entry.ordinal === 5)).toBe(false);
	});

	it('reports unavailable instead of cap-reached when the fifth response passes the target', async () => {
		const pages = [
			[filler(18), filler(19)],
			[filler(16), filler(17)],
			[filler(14), filler(15)],
			[filler(12), filler(13)],
			[filler(4), filler(5)],
		];
		const reader = host(pages);
		await expect(loadScriptRequestPages(target, reader)).resolves.toBe('unavailable');
		expect(reader.calls).toBe(5);
		expect(reader.rawConsumed).toBe(5);
	});

	it('caps raw responses shared across a logical load that issues several', async () => {
		const pages = [
			[filler(18), filler(19)],
			[filler(16), filler(17)],
			[request(), filler(14)],
		];
		const reader = host(pages, { rawCost: 2 });
		await expect(loadScriptRequestPages(target, reader)).resolves.toBe('cap-reached');
		expect(reader.rawConsumed).toBe(5);
		expect(reader.entries().some((entry) => entry.ordinal === 5)).toBe(false);
	});

	it('checks exact id, type, and ordinal before accepting a request', async () => {
		for (const wrong of [
			request(6),
			request(5, 'garcon-script:3502b645-222b-49d2-ac39-1c91f9fb1175'),
			{ ordinal: 5, message: new AssistantMessage(time, 'not a script') },
		]) {
			const reader = host([[wrong], [filler(3), filler(4)], [filler(1), filler(2)]]);
			await expect(loadScriptRequestPages(target, reader)).resolves.toBe('unavailable');
		}
	});

	it('never reports loaded when the matching request is not in visible rows', async () => {
		const reader = host([], {
			nextBefore: 5,
			visibleRows: (_entries, rows) => rows.filter((row) => row.kind === 'message' && row.ordinal !== 5),
			apply: (state) => {
				state.setEntries([request(), result(), filler(21)], 5);
				return 'loaded';
			},
		});
		reader.setEntries([request(), result(), filler(21)], 5);
		await expect(loadScriptRequestPages(target, reader)).resolves.toBe('unavailable');
		expect(reader.calls).toBe(0);
	});

	it('reveals buffered rows before any network fetch', async () => {
		const reader = host([], { buffered: true, visibleCount: 2 });
		reader.setEntries([request(), filler(19), result()], 20);
		await expect(loadScriptRequestPages(target, reader)).resolves.toBe('loaded');
		expect(reader.reveals).toBeGreaterThan(0);
		expect(reader.calls).toBe(0);
	});

	it('stops before revealing when the application gate invalidates', async () => {
		const reader = host([], { buffered: true, visibleCount: 2 });
		reader.setEntries([request(), filler(19), result()], 20);
		await expect(
			loadScriptRequestPages(target, reader, { applicationGate: async () => 'invalidated' }),
		).resolves.toBe('cancelled');
		expect(reader.reveals).toBe(0);
		expect(reader.calls).toBe(0);
	});

	it('rejects a command separated from the result by an agent switch', async () => {
		const reader = host([[request(), filler(10)]]);
		reader.setEntries([agentSwitch(19), result(), filler(21)], 20);
		await expect(loadScriptRequestPages(target, reader)).resolves.toBe('unavailable');
	});

	it('pairs a command when the agent switch precedes the command', async () => {
		const reader = host([[agentSwitch(4), request(), filler(10)]]);
		await expect(loadScriptRequestPages(target, reader)).resolves.toBe('loaded');
	});

	it('rejects a result that precedes the referenced request ordinal', async () => {
		const reader = host([], { nextBefore: 4 });
		reader.setEntries([result(4), filler(10)], 4);
		await expect(loadScriptRequestPages(target, reader)).resolves.toBe('unavailable');
	});

	it('requires the exact result row with the same request anchor and tool id', async () => {
		for (const wrongResult of [
			result(20, { requestOrdinal: 4 }),
			result(20, { requestViewId: '99999999-222b-49d2-ac39-1c91f9fb1174' }),
		]) {
			const reader = host([[request(), filler(10)]]);
			reader.setEntries([wrongResult, filler(21)], 20);
			await expect(loadScriptRequestPages(target, reader)).resolves.toBe('cancelled');
		}
	});

	it('stops when a stale selection changes chat, view, surface, or removes the result', async () => {
		const changedChat = host([[request(), filler(10)]], {
			onLoad: (state) => state.setIdentity({ chatId: 'other-chat', transcriptViewId: view }),
		});
		await expect(loadScriptRequestPages(target, changedChat)).resolves.toBe('cancelled');
		const changedView = host([[request(), filler(10)]], {
			onLoad: (state) => state.setIdentity({ chatId: 'synthetic-chat', transcriptViewId: 'other-view' }),
		});
		await expect(loadScriptRequestPages(target, changedView)).resolves.toBe('view-changed');
		const changedSurface = host([[request(), filler(10)]], {
			onLoad: (state) => state.setIdentity({
				chatId: 'synthetic-chat',
				transcriptViewId: view,
				surfaceRevision: 1,
			}),
		});
		await expect(loadScriptRequestPages(target, changedSurface)).resolves.toBe('cancelled');
		const removedResult = host([[request(), filler(10)]], {
			onLoad: (state) => state.setEntries([request(), filler(10)], 5),
		});
		await expect(loadScriptRequestPages(target, removedResult)).resolves.toBe('cancelled');
	});

	it('stops on exhausted history, stalls, failed loads, and initial identity changes', async () => {
		const empty = host([]);
		await expect(loadScriptRequestPages(target, empty)).resolves.toBe('unavailable');
		const exhausted = host([], { result: 'exhausted' });
		await expect(loadScriptRequestPages(target, exhausted)).resolves.toBe('unavailable');
		const failed = host([[filler(18), filler(19)]], { result: 'failed' });
		await expect(loadScriptRequestPages(target, failed)).resolves.toBe('failed');
		const invalidated = host([[filler(18), filler(19)]], { result: 'invalidated' });
		await expect(loadScriptRequestPages(target, invalidated)).resolves.toBe('cancelled');
		const stalled = host([[filler(18), filler(19)]], { stall: true });
		await expect(loadScriptRequestPages(target, stalled)).resolves.toBe('unavailable');
		const changedView = host([], { view: 'other-view' });
		await expect(loadScriptRequestPages(target, changedView)).resolves.toBe('view-changed');
		const changedChat = host([], { chat: 'other-chat' });
		await expect(loadScriptRequestPages(target, changedChat)).resolves.toBe('cancelled');
	});

	it('stops when paging passes the target ordinal without finding the request', async () => {
		const reader = host([[filler(18), filler(19)], [filler(4), filler(6)]]);
		await expect(loadScriptRequestPages(target, reader)).resolves.toBe('unavailable');
		expect(reader.calls).toBe(2);
		const alreadyPassed = host([], { nextBefore: 5 });
		await expect(loadScriptRequestPages(target, alreadyPassed)).resolves.toBe('unavailable');
		expect(alreadyPassed.calls).toBe(0);
	});

	it('stops on a disjoint splice or overlapping prepend', async () => {
		const replaced = host([[filler(18), filler(19)]], {
			apply: (state) => {
				state.setEntries([filler(18), filler(19), result()], 17);
				return 'loaded';
			},
		});
		await expect(loadScriptRequestPages(target, replaced)).resolves.toBe('unavailable');
		const overlapping = host([[filler(18), filler(19)]], {
			apply: (state, page) => {
				state.setEntries([filler(20), ...page, ...state.entries()], 17);
				return 'loaded';
			},
		});
		await expect(loadScriptRequestPages(target, overlapping)).resolves.toBe('unavailable');
	});

	it('allows ordered live tail growth while prepending earlier rows', async () => {
		const reader = host([[filler(18), filler(19)], [request(), filler(10)]], {
			apply: (state, page) => {
				const hasTail = state.entries().some((item) => item.ordinal === 22);
				state.setEntries(
					[...page, ...state.entries(), ...(hasTail ? [] : [filler(22)])],
					page[0]!.ordinal,
				);
				return 'loaded';
			},
		});
		await expect(loadScriptRequestPages(target, reader)).resolves.toBe('loaded');
		expect(reader.calls).toBe(2);
	});

	it('rejects replaced spans and unordered or overlapping tail growth', async () => {
		const replacedSpan = host([[filler(18), filler(19)]], {
			apply: (state, page) => {
				const [resultRow] = state.entries();
				state.setEntries(
					[...page, resultRow!, filler(21), filler(22)],
					page[0]!.ordinal,
				);
				return 'loaded';
			},
		});
		await expect(loadScriptRequestPages(target, replacedSpan)).resolves.toBe('unavailable');
		const unorderedTail = host([[filler(18), filler(19)]], {
			apply: (state, page) => {
				state.setEntries(
					[...page, ...state.entries(), filler(20)],
					page[0]!.ordinal,
				);
				return 'loaded';
			},
		});
		await expect(loadScriptRequestPages(target, unorderedTail)).resolves.toBe('unavailable');
		const duplicateTail = host([[filler(18), filler(19)]], {
			apply: (state, page) => {
				state.setEntries(
					[...page, ...state.entries(), filler(22), filler(22)],
					page[0]!.ordinal,
				);
				return 'loaded';
			},
		});
		await expect(loadScriptRequestPages(target, duplicateTail)).resolves.toBe('unavailable');
	});
});
