import { seedTranscript } from '$lib/chat/transcript/__tests__/transcript-fixture.js';
import { describe, expect, it } from 'vitest';
import { AssistantMessage, AssistantProgressMessage, BashToolUseMessage, GarconScriptToolUseMessage, GarconScriptUpdateMessage, GrepToolUseMessage, ReadToolUseMessage, ThinkingMessage, ToolResultMessage, UserMessage } from '$shared/chat-types';
import { CommandOutputMessage, CommandResultMessage, TranscriptNoticeMessage, type ChatMessage } from '$shared/chat-types';
import { parseServerWsMessage } from '$shared/ws-events';
import {
	ActiveTranscriptState,
	type ChatDisplayRow,
} from '$lib/chat/transcript/active-transcript-state.svelte.js';
import type { ConversationFeedMutationClock } from '$lib/chat/transcript/conversation-feed-mutations.js';
import { compileHiddenBashCommandPatterns } from '$lib/chat/transcript/hidden-bash-commands.js';
import { ACTIVE_TRANSCRIPT_RETENTION_LIMIT } from '$lib/chat/transcript/transcript-page-progress.js';
import { ConversationFeedProjectionState } from '../conversation-feed-projection-state.svelte.js';
import { estimateConversationFeedItemSize, resolveConversationVirtualTarget } from '../conversation-feed-virtual-items.js';

const TS = '2026-08-03T00:00:00.000Z';
type ProjectionInput = Parameters<ConversationFeedProjectionState['reconcile']>[0];

const NO_HIDDEN_TOOL_TYPES: ProjectionInput['hiddenToolTypes'] = [];
const NO_PENDING_PERMISSIONS: ProjectionInput['pendingPermissions'] = [];

function clock(
	dataRevision: number,
	overrides: Partial<ConversationFeedMutationClock['lastRevisionByKind']> = {},
): ConversationFeedMutationClock {
	return {
		dataRevision,
		lastResponseRevisionByMessageType:
			overrides['live-append'] === undefined
				? {}
				: { 'assistant-message': overrides['live-append'] },
		lastRevisionByKind: {
			initial: 0,
			'live-append': 0,
			'history-earlier': 0,
			'history-later': 0,
			replacement: 0,
			'presentation-structure': 0,
			...overrides,
		},
	};
}

function rows(content = 'hello'): ChatDisplayRow[] {
	return [
		{ kind: 'message', id: 'generation-1:1', message: new UserMessage(TS, 'prompt') },
		{ kind: 'message', id: 'generation-1:2', message: new AssistantMessage(TS, content) },
	];
}

function input(overrides: Partial<ProjectionInput> = {}): ProjectionInput {
	return {
		surfaceIdentity: 'chat-1:generation-1',
		rows: rows(),
		chatId: 'chat-1',
		mutationClock: clock(1, { replacement: 1 }),
		hiddenToolTypes: NO_HIDDEN_TOOL_TYPES,
		hiddenBashCommands: null,
		showThinking: true,
		combineToolUseMessages: false,
		expandedToolMemberIds: new Set(),
		protectedVirtualKeys: [],
		isLiveWindow: true,
		showRefreshError: false,
		earlierBoundary: 'hidden',
		showLaterBoundary: false,
		transcriptViewId: 'generation-1',
		pendingPermissions: NO_PENDING_PERMISSIONS,
		...overrides,
	};
}

function expectMatchesFullProjection(
	actual: ReturnType<ConversationFeedProjectionState['reconcile']>,
	config: ProjectionInput,
): void {
	const full = new ConversationFeedProjectionState().reconcile(config);
	expect(actual.model).toEqual(full.model);
	expect(actual.renderModel).toEqual(full.renderModel);
	expect(actual.geometry.keys).toEqual(full.geometry.keys);
	expect(actual.geometry.estimates).toEqual(full.geometry.estimates);
}

describe('ConversationFeedProjectionState', () => {
	it.each([120, 3000])('retains the tool alias index on a visible receiver append after %i ledger entries', (count) => {
		const chatId = 'chat-1';
		const transcriptViewId = 'generation-1';
		const transcript = new ActiveTranscriptState(undefined, null, { combineMessages: true });
		const history = Array.from({ length: count }, (_, index) => {
			const toolId = `read-${Math.floor(index / 3)}`;
			const message = index % 3 === 0 ? new ReadToolUseMessage(TS, toolId, '/synthetic')
				: index % 3 === 1 ? new ToolResultMessage(TS, toolId, { raw: 'result' }, false)
				: new AssistantMessage(TS, 'Synthetic response');
			return { ordinal: index + 1, message };
		});
		seedTranscript(transcript, chatId, transcriptViewId, history, {
			lastOrdinal: count, pageOldestOrdinal: 1, nextBeforeOrdinal: null, hasMore: false,
		});
		const config = input({ combineToolUseMessages: true });
		const controller = new ConversationFeedProjectionState();
		const project = () => controller.reconcile({
			...config, rows: transcript.visibleRows, mutationClock: transcript.feedMutationClock,
		}).model;
		const before = project();
		const ordinal = count + 1;
		const batch = parseServerWsMessage({
			type: 'chat-messages', chatId, transcriptViewId, firstOrdinal: ordinal, lastOrdinal: ordinal,
			messages: [{ ordinal, message: { type: 'assistant-message', content: 'Next response', timestamp: TS } }],
			resendCandidates: [],
		});
		if (batch?.type !== 'chat-messages') throw new Error('Expected a typed transcript batch');
		expect(transcript.applyMessages(chatId, transcriptViewId, batch.messages, ordinal, ordinal)).toBe('applied');
		const after = project();

		expect(before.rowIdByToolAnchorId.size).toBe(count / 3);
		expect(after.rowIdByToolAnchorId).toBe(before.rowIdByToolAnchorId);
		const retained = new Set(Object.values(after));
		let replacedIndexEntries = 0;
		for (const value of Object.values(before)) {
			if (value instanceof Map && !retained.has(value)) replacedIndexEntries += value.size;
		}
		expect(replacedIndexEntries).toBeLessThanOrEqual(count * 4 / 3 + 2);
		expect(before.indexByRowId.has(`${transcriptViewId}:${ordinal}`)).toBe(false);
		expect(after.items.at(-2)).toMatchObject({ kind: 'transcript', item: { id: `${transcriptViewId}:${ordinal}` } });
	});

	it.each([false, true])('does not inspect historical messages or rebuild their targets on a text append (combined=%s)', (combined) => {
		let messageReads = 0;
		let toolIdReads = 0;
		const history: ChatDisplayRow[] = Array.from({ length: 128 }, (_, index) => {
			const tool = new ReadToolUseMessage(TS, `tool-${index}`, '/synthetic');
			Object.defineProperty(tool, 'toolId', { get() { toolIdReads++; return `tool-${index}`; } });
			return {
				kind: 'message', ordinal: index + 1, id: `generation-1:${index + 1}`,
				get message() { messageReads++; return tool; },
			};
		});
		const projections = new ConversationFeedProjectionState();
		const config = input({ rows: history, combineToolUseMessages: combined });
		const previous = projections.reconcile(config);
		messageReads = toolIdReads = 0;

		const appended: ProjectionInput = {
			...config,
			rows: [...history,
				{ kind: 'message', id: 'generation-1:129', ordinal: 129, message: new UserMessage(TS, 'Synthetic input') },
				{ kind: 'message', id: 'generation-1:130', ordinal: 130, message: new AssistantMessage(TS, 'Synthetic response') },
			],
			mutationClock: clock(2, { 'live-append': 2 }),
		};
		const next = projections.reconcile(appended);
		expect({ messageReads, toolIdReads }).toEqual({ messageReads: 0, toolIdReads: 0 });
		expect(previous.model.rowIdByToolAnchorId.size).toBe(128);
		expect(next.model.rowIdByToolAnchorId).toBe(previous.model.rowIdByToolAnchorId);
		expect(previous.model.indexByRowId.has('generation-1:129')).toBe(false);
		expectMatchesFullProjection(next, appended);
	});

	it('keeps tool aliases scoped to their snapshot through prepend and view replacement', () => {
		const row = (ordinal: number, message: ChatMessage): ChatDisplayRow => ({
			kind: 'message', ordinal, id: `generation-1:${ordinal}`, message,
		});
		const tool = () => new ReadToolUseMessage(TS, 'reused', '/synthetic');
		const controller = new ConversationFeedProjectionState();
		const config = input({ rows: [row(4, tool())], combineToolUseMessages: true });
		const first = controller.reconcile(config);
		const earlier = {
			...config, mutationClock: clock(2, { 'history-earlier': 2 }),
			rows: [row(1, new UserMessage(TS, 'Synthetic input')), row(2, tool()),
				row(3, new ToolResultMessage(TS, 'reused', { raw: 'result' }, false)), ...config.rows],
		};
		const prepended = controller.reconcile(earlier);
		const replacement = {
			...config, surfaceIdentity: 'chat-1:generation-2', transcriptViewId: 'generation-2',
			rows: [], mutationClock: clock(3, { replacement: 3 }),
		};
		const replaced = controller.reconcile(replacement);
		expectMatchesFullProjection(prepended, earlier);
		expectMatchesFullProjection(replaced, replacement);

		const alias = { kind: 'dom-anchor', id: 'tool-input-reused' } as const;
		expect(resolveConversationVirtualTarget(first.model, alias)).toEqual({
			index: 1, innerRowId: 'tool-group:generation-1:4', collapsedMemberRowId: 'generation-1:4',
		});
		expect(resolveConversationVirtualTarget(prepended.model, alias)).toEqual({
			index: 2, innerRowId: 'tool-group:generation-1:2', collapsedMemberRowId: 'generation-1:4',
		});
		expect(resolveConversationVirtualTarget(replaced.model, alias)).toBeUndefined();
	});

	it.each([
		{ combined: true, duplicate: 'previous' },
		{ combined: false, duplicate: 'new' },
	])('rejects a duplicate $duplicate row without changing published targets (combined=$combined)', ({ combined, duplicate }) => {
		const projections = new ConversationFeedProjectionState();
		const config = input({
			combineToolUseMessages: combined,
			rows: [{ kind: 'message', id: 'previous', message: new ReadToolUseMessage(TS, 'tool', '/synthetic') }],
		});
		const previous = projections.reconcile(config);
		const appended = { kind: 'message' as const, id: 'new', message: new AssistantMessage(TS, 'Synthetic response') };
		expect(() => projections.reconcile({
			...config, rows: [...config.rows, appended, { ...appended, id: duplicate }],
			mutationClock: clock(2, { 'live-append': 2 }),
		})).toThrow('Duplicate conversation feed key');
		expect([...previous.model.indexByRowId.keys()]).toEqual(['previous']);
	});

	it.each(['none', 'all', 'mixed'])('matches full combined projection through generated appends (expanded=%s)', (expanded) => {
		const projections = new ConversationFeedProjectionState();
		let config = input({ rows: [], combineToolUseMessages: true, earlierBoundary: 'when-collapsed',
			expandedToolMemberIds: new Set(Array.from({ length: 160 }, (_, i) => i)
				.filter(i => expanded === 'all' || (expanded === 'mixed' && i % 3 === 0))
				.map(i => `generated:${i}`)) });
		let previous = projections.reconcile(config);
		let seed = 17;
		let reusedPrefixes = 0;
		for (let index = 0; index < 160; index++) {
			seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0;
			const toolId = `tool-${index % 7}`;
			let message: ChatMessage;
			switch (seed % 4) {
				case 0:
					message = new ToolResultMessage(TS, toolId, { raw: 'synthetic' }, false);
					break;
				case 1:
					message = new AssistantMessage(TS, 'synthetic');
					break;
				default:
					message = new ReadToolUseMessage(TS, toolId, '/synthetic');
			}
			const nextRow: ChatDisplayRow = { kind: 'message', id: `generated:${index}`, ordinal: index + 1, message };
			config = { ...config, rows: [...config.rows, nextRow], mutationClock: clock(index + 2, { 'live-append': index + 2 }) };
			const savedPrevious = new Map(previous.model.indexByRowId);
			const next = projections.reconcile(config);
			expectMatchesFullProjection(next, config);
			expect(previous.model.indexByRowId).toEqual(savedPrevious);
			const prefix = previous.model.items.find(item => item.kind === 'transcript');
			if (prefix && next.model !== previous.model && next.model.items.includes(prefix)) reusedPrefixes++;
			previous = next;
		}
		expect(reusedPrefixes).toBeGreaterThan(100);
	});

	it('reuses a combined prefix through filtered rows, mixed groups, protected keys and command appends', () => {
		const projections = new ConversationFeedProjectionState();
		const messageRow = (id: string, message: ChatMessage): ChatDisplayRow => ({ kind: 'message', id, message });
		let config = input({ combineToolUseMessages: true, showThinking: false,
			hiddenToolTypes: ['grep-tool-use'], expandedToolMemberIds: new Set(['expanded']),
			protectedVirtualKeys: [JSON.stringify(['chat-1:generation-1', 'transcript:protected'])],
			rows: [
				...rows(),
				messageRow('expanded', new ReadToolUseMessage(TS, 'expanded', '/synthetic')),
				messageRow('separator-a', new AssistantMessage(TS, 'synthetic')),
				messageRow('collapsed', new ReadToolUseMessage(TS, 'collapsed', '/synthetic')),
				messageRow('separator-b', new AssistantMessage(TS, 'synthetic')),
				messageRow('protected', new ReadToolUseMessage(TS, 'protected', '/synthetic')),
			] });
		let previous = projections.reconcile(config);
		expect(previous.model.items.filter(item => item.kind === 'tool-group').map(item => item.expanded))
			.toEqual([true, false, true]);
		const appended = [
			new ThinkingMessage(TS, 'hidden'), new GrepToolUseMessage(TS, 'hidden', 'pattern', '/synthetic'),
			new ReadToolUseMessage(TS, 'extension', '/synthetic'), new AssistantMessage(TS, 'synthetic'),
			new CommandOutputMessage(TS, 'new-command', 'stdout', 'plain', 'synthetic', { executorId: 'local', projectPath: '/synthetic' }),
			new TranscriptNoticeMessage(TS, 'Synthetic notice', { type: 'publication-gap' }),
		];
		for (const [index, message] of appended.entries()) {
			config = { ...config, rows: [...config.rows, messageRow(`append:${index}`, message)],
				mutationClock: clock(index + 2, { 'live-append': index + 2 }) };
			const next = projections.reconcile(config);
			expectMatchesFullProjection(next, config);
			const prefix = previous.model.items.find(item => item.kind === 'transcript');
			expect(prefix).toBeDefined();
			expect(next.model.items.find(item => item.key === prefix!.key)).toBe(prefix);
			previous = next;
		}
	});

	it.each([false, true])('moves a pending permission inline when its anchor arrives (combined=%s)', (combined) => {
		const projections = new ConversationFeedProjectionState();
		const pendingPermissions: ProjectionInput['pendingPermissions'] = [{
			permissionOccurrenceId: 'synthetic-permission',
			requestedTool: new BashToolUseMessage(TS, 'pending-tool', 'printf synthetic'),
			transcript: { transcriptViewId: 'generation-1', afterOrdinal: 3 },
		}];
		const initialRows = rows().map((row, index) => ({ ...row, ordinal: index + 1 }));
		let config = input({ rows: initialRows, combineToolUseMessages: combined, pendingPermissions });
		const previous = projections.reconcile(config);
		expect(previous.model.items.findIndex(item => item.kind === 'permission'))
			.toBeGreaterThan(previous.model.indexByRowId.get('generation-1:2')!);
		config = { ...config, rows: [...initialRows,
			{ kind: 'message', id: 'generation-1:3', ordinal: 3, message: new ReadToolUseMessage(TS, 'arrived', '/synthetic') },
			{ kind: 'message', id: 'generation-1:4', ordinal: 4, message: new AssistantMessage(TS, 'after anchor') },
		], mutationClock: clock(2, { 'live-append': 2 }) };
		const next = projections.reconcile(config);
		expectMatchesFullProjection(next, config);
		expect(next.model.items.findIndex(item => item.kind === 'permission'))
			.toBe(next.model.indexByRowId.get('generation-1:3')! + 1);
		expect(next.model.items.findIndex(item => item.kind === 'permission'))
			.toBeLessThan(next.model.indexByRowId.get('generation-1:4')!);
	});

	it.each(['expanded', 'protected'])('rebuilds a collapsed tail when an appended member is predeclared %s', (mode) => {
		const projections = new ConversationFeedProjectionState();
		let config = input({
			rows: [{ kind: 'message', id: 'generation-1:1', ordinal: 1, message: new ReadToolUseMessage(TS, 'first', '/synthetic') }],
			combineToolUseMessages: true, earlierBoundary: 'when-collapsed',
			expandedToolMemberIds: new Set(mode === 'expanded' ? ['generation-1:2'] : []),
			protectedVirtualKeys: mode === 'protected' ? [JSON.stringify(['chat-1:generation-1', 'transcript:generation-1:2'])] : [],
		});
		const previous = projections.reconcile(config);
		expect(previous.model.items.find(item => item.kind === 'tool-group')?.expanded).toBe(false);
		expect(previous.model.items.some(item => item.kind === 'earlier-boundary')).toBe(true);
		config = { ...config, rows: [...config.rows,
			{ kind: 'message', id: 'generation-1:2', ordinal: 2, message: new ReadToolUseMessage(TS, 'second', '/synthetic') },
		], mutationClock: clock(2, { 'live-append': 2 }) };
		const next = projections.reconcile(config);
		expectMatchesFullProjection(next, config);
		expect(next.model.items.find(item => item.kind === 'tool-group')?.expanded).toBe(true);
		expect(next.model.items.some(item => item.kind === 'earlier-boundary')).toBe(false);
		for (const row of config.rows) {
			expect(next.model.items[next.model.indexByRowId.get(row.id)!]).toMatchObject({ kind: 'transcript', item: { id: row.id } });
		}
	});

	it('appends a wide tail without variadic insertion and preserves geometry', () => {
		const projections = new ConversationFeedProjectionState();
		const prefix = rows();
		const first = projections.reconcile(input({ rows: prefix }));
		const tail: ChatDisplayRow[] = Array.from({ length: 150_000 }, (_, i) => ({
			kind: 'message', id: `generation-1:${i + 3}`, message: new AssistantMessage(TS, 'synthetic'),
		}));
		const result = projections.reconcile(input({ rows: prefix.concat(tail), mutationClock: clock(2, { 'live-append': 2 }) }));
		expect(result.model.items.length).toBe(first.model.items.length + tail.length);
		expect(result.geometry.keys).toEqual(result.model.items.map(item => item.key));
		expect(result.geometry.estimates).toEqual(result.model.items.map(estimateConversationFeedItemSize));
		expect(result.geometry.geometryRevision).toBeGreaterThan(first.geometry.geometryRevision);
	}, 30_000);

	const commandContext = { executorId: 'local', projectPath: '/project' };
	const plain = new CommandOutputMessage(TS, 'command', 'stdout', 'plain', 'output', commandContext);
	const markdown = new CommandOutputMessage(TS, 'command', 'stdout', 'markdown', '# heading', commandContext);
	const stderr = new CommandOutputMessage(TS, 'command', 'stderr', 'plain', 'diagnostic', commandContext);
	const complete = new CommandResultMessage(TS, 'command', {
		outcome: 'finished', exitCode: 0, signal: null, capture: 'complete',
		cwd: { kind: 'reported', path: '/project' },
	});
	const failed = new CommandResultMessage(TS, 'command', { ...complete.result, outcome: 'failed', exitCode: 7 });
	const warning = new CommandResultMessage(TS, 'command', { ...complete.result, capture: 'truncated' });
	const gap = new TranscriptNoticeMessage(TS, 'Lost output', { type: 'publication-gap' });
	const errorNotice: ChatDisplayRow = { kind: 'local-notice', id: 'local-error', noticeType: 'error', content: failed.content, timestamp: TS };

	it.each([
		{ name: 'plain streams and failure', messages: [plain, stderr, failed, errorNotice], retainsPrefix: true },
		{ name: 'warning', messages: [plain, warning], retainsPrefix: true },
		{ name: 'hidden success', messages: [plain, complete], retainsPrefix: true },
		{ name: 'Markdown completion', messages: [markdown, complete], retainsPrefix: false },
		{ name: 'duplicate output', messages: [markdown, complete, markdown], retainsPrefix: false },
		{ name: 'duplicate result', messages: [markdown, complete, complete], retainsPrefix: false },
		{ name: 'publication gap', messages: [stderr, gap, markdown, complete], retainsPrefix: false },
		{ name: 'durable row after duplicate diagnostic', messages: [plain, failed, errorNotice, new AssistantMessage(TS, 'after')], retainsPrefix: false },
	].flatMap(example => [false, true].map(combineToolUseMessages => ({ ...example, combineToolUseMessages }))))(
		'matches full virtualization for $name (combined=$combineToolUseMessages)', ({ name, messages, retainsPrefix, combineToolUseMessages }) => {
		const projections = new ConversationFeedProjectionState();
		let config = input({ rows: [rows()[0]!], combineToolUseMessages });
		let previous = projections.reconcile(config);
		for (const [index, message] of messages.entries()) {
			const row: ChatDisplayRow = 'kind' in message ? message : {
				kind: 'message', id: `command-row:${index}`, ordinal: index + 2, message,
			};
			config = { ...config, rows: [...config.rows, row], mutationClock: clock(index + 2, { 'live-append': index + 2 }) };
			const next = projections.reconcile(config);
			expectMatchesFullProjection(next, config);
			if (next.geometry !== previous.geometry) expect(next.geometry.endBehavior).toBe('restore-if-pinned');
			if (retainsPrefix) expect(next.model.items[1]).toBe(previous.model.items[1]);
			previous = next;
		}
		if (name === 'durable row after duplicate diagnostic') {
			expect(previous.model.indexByRowId.has('local-error')).toBe(true);
			expect(previous.renderModel.items.find(item => item.id === 'local-error')).not.toHaveProperty('duplicateOfRowId');
		}
	});

	it('groups only visible adjacent ordinary inputs after result and thinking policy', () => {
		const projectedRows: ChatDisplayRow[] = [
			{ kind: 'message', id: 'generation-1:1', message: new BashToolUseMessage(TS, 'a', 'pwd') },
			{ kind: 'message', id: 'generation-1:2', message: new ToolResultMessage(TS, 'a', { raw: 'ok' }, false) },
			{ kind: 'message', id: 'generation-1:3', message: new ThinkingMessage(TS, 'hidden') },
			{ kind: 'message', id: 'generation-1:4', message: new ReadToolUseMessage(TS, 'b', '/a') },
			{ kind: 'message', id: 'generation-1:5', message: new GrepToolUseMessage(TS, 'c', 'needle') },
			{ kind: 'message', id: 'generation-1:6', message: new ToolResultMessage(TS, 'c', { raw: 'match' }, false) },
			{ kind: 'message', id: 'generation-1:7', message: new ReadToolUseMessage(TS, 'd', '/b') },
			{ kind: 'message', id: 'generation-1:8', message: new AssistantMessage(TS, 'done') },
		];
		const projection = new ConversationFeedProjectionState().reconcile(input({
			rows: projectedRows,
			showThinking: false,
			combineToolUseMessages: true,
		}));
		const groups = projection.model.items.filter((item) => item.kind === 'tool-group');
		expect(groups).toHaveLength(2);
		expect(groups[0]?.members.map((member) => member.item.id)).toEqual([
			'generation-1:1', 'generation-1:4', 'generation-1:5',
		]);
		expect(groups[1]?.members.map((member) => member.item.id)).toEqual([
			'generation-1:7',
		]);
		expect(projection.model.indexByRowId.get('generation-1:1')).toBe(
			projection.model.indexByRowId.get('generation-1:5'),
		);
		expect(projection.model.indexByRowId.has('generation-1:2')).toBe(false);
		expect(projection.model.indexByRowId.has('generation-1:3')).toBe(false);
		expect(projection.model.items[projection.model.indexByRowId.get('generation-1:6')!]).toMatchObject({ kind: 'transcript' });
		expect(projection.model.items[projection.model.indexByRowId.get('generation-1:7')!]).toMatchObject({ kind: 'tool-group' });
		expect(projection.renderModel.toolResultRowIdByUseRowId.get('generation-1:5')).toBe('generation-1:6');
	});

	it('rebuilds grouped membership on tail append, disclosure, and setting changes', () => {
		const firstRows: ChatDisplayRow[] = [
			{ kind: 'message', id: 'generation-1:1', message: new ReadToolUseMessage(TS, 'a', '/a') },
		];
		const secondRows = [
			...firstRows,
			{ kind: 'message' as const, id: 'generation-1:2', message: new ReadToolUseMessage(TS, 'b', '/b') },
		];
		const thirdRows = [
			...secondRows,
			{ kind: 'message' as const, id: 'generation-1:3', message: new ReadToolUseMessage(TS, 'c', '/c') },
		];
		const projections = new ConversationFeedProjectionState();
		const first = projections.reconcile(input({ rows: firstRows, combineToolUseMessages: true }));
		const firstGroup = first.model.items.find((item) => item.kind === 'tool-group');
		expect(firstGroup?.members).toHaveLength(1);
		const second = projections.reconcile(input({ rows: secondRows, combineToolUseMessages: true, mutationClock: clock(2, { 'live-append': 2 }) }));
		const secondGroup = second.model.items.find((item) => item.kind === 'tool-group');
		expect(secondGroup?.key).toBe(firstGroup?.key);
		expect(secondGroup?.members).toHaveLength(2);
		const third = projections.reconcile(input({ rows: thirdRows, combineToolUseMessages: true, mutationClock: clock(3, { 'live-append': 3 }) }));
		const thirdGroup = third.model.items.find((item) => item.kind === 'tool-group');
		expect(thirdGroup?.key).toBe(secondGroup?.key);
		expect(thirdGroup?.members).toHaveLength(3);
		expect(third.geometry.geometryRevision).toBeGreaterThan(second.geometry.geometryRevision);
		const expandedIds = new Set(['generation-1:2']);
		const expanded = projections.reconcile(input({ rows: thirdRows, combineToolUseMessages: true, expandedToolMemberIds: expandedIds, mutationClock: clock(3, { 'live-append': 3 }) }));
		expect(expanded.model.items.filter((item) => item.kind === 'transcript')).toHaveLength(3);
		expect(expanded.model.items.find((item) => item.kind === 'tool-group')?.expanded).toBe(true);
		const off = projections.reconcile(input({ rows: thirdRows, combineToolUseMessages: false, mutationClock: clock(3, { 'live-append': 3 }) }));
		expect(off.model.items.some((item) => item.kind === 'tool-group')).toBe(false);
		expect(off.model.indexByRowId.size).toBe(3);
	});
	it('namespaces virtual keys without changing semantic row targets', () => {
		const projection = new ConversationFeedProjectionState().reconcile(input());

		expect(projection.model.items[0]?.key).toContain('chat-1:generation-1');
		expect(projection.model.indexByRowId.get('generation-1:1')).toBe(1);
		expect(projection.renderModel.items[0]?.id).toBe('generation-1:1');
	});

	it('hides pattern-matched bash rows and rebuilds geometry when the matcher changes', () => {
		const bashRows: ChatDisplayRow[] = [
			{ kind: 'message', id: 'generation-1:1', message: new UserMessage(TS, 'prompt') },
			{
				kind: 'message',
				id: 'generation-1:2',
				message: new BashToolUseMessage(TS, 'bash-1', 'git status'),
			},
			{
				kind: 'message',
				id: 'generation-1:3',
				message: new ToolResultMessage(TS, 'bash-1', { raw: 'ok' }, false),
			},
			{ kind: 'message', id: 'generation-1:4', message: new AssistantMessage(TS, 'done') },
		];
		const mutationClock = clock(3, { replacement: 1, 'live-append': 3 });
		const projections = new ConversationFeedProjectionState();
		const initial = projections.reconcile(input({ rows: bashRows, mutationClock }));

		expect(initial.model.indexByRowId.has('generation-1:2')).toBe(true);

		const hidden = projections.reconcile(
			input({
				rows: bashRows,
				mutationClock,
				hiddenBashCommands: compileHiddenBashCommandPatterns([
					{ pattern: 'git *', mode: 'glob' },
				]),
			}),
		);

		expect(hidden.model.indexByRowId.has('generation-1:2')).toBe(false);
		expect(hidden.model.indexByRowId.has('generation-1:1')).toBe(true);
		expect(hidden.model.indexByRowId.has('generation-1:4')).toBe(true);
		expect(hidden.geometry).not.toBe(initial.geometry);

		const restored = projections.reconcile(
			input({
				rows: bashRows,
				mutationClock,
				hiddenBashCommands: null,
			}),
		);

		expect(restored.model.indexByRowId.has('generation-1:2')).toBe(true);
		expect(restored.model.indexByRowId.has('generation-1:3')).toBe(false);
		expect(restored.renderModel.items).toHaveLength(4);
		expect(restored.geometry).not.toBe(hidden.geometry);
	});

	it('acknowledges content-only streaming without publishing new geometry', () => {
		const projections = new ConversationFeedProjectionState();
		const first = projections.reconcile(input());
		const streamed = projections.reconcile(
			input({
				rows: rows('hello world'),
				mutationClock: clock(2, { replacement: 1, 'live-append': 2 }),
			}),
		);

		expect(streamed.projectedDataRevision).toBe(2);
		expect(streamed.geometry).toBe(first.geometry);
		expect(streamed.renderModel).not.toBe(first.renderModel);
	});

	it('extends a retained transcript incrementally below the retention limit', () => {
		const transcript = new ActiveTranscriptState();
		const projections = new ConversationFeedProjectionState();
		const initialCount = ACTIVE_TRANSCRIPT_RETENTION_LIMIT - 1;
		const deepEntries = Array.from({ length: initialCount }, (_, index) => ({
			ordinal: index + 1,
			message:
				index % 2 === 0
					? new UserMessage(TS, `prompt ${index + 1}`)
					: new AssistantMessage(TS, `response ${index + 1}`),
		}));
		seedTranscript(transcript, 'chat-1', 'generation-1', deepEntries, {
			lastOrdinal: initialCount,
			pageOldestOrdinal: 1,
			nextBeforeOrdinal: null,
			hasMore: false,
		});
		transcript.revealAllLoadedMessages();
		const initialRows = transcript.visibleRows;
		const first = projections.reconcile(
			input({ rows: initialRows, mutationClock: transcript.feedMutationClock }),
		);
		const oldEndKey = first.model.items.at(-1)?.key;

		transcript.applyMessages(
			'chat-1',
			'generation-1',
			[
				{
					ordinal: ACTIVE_TRANSCRIPT_RETENTION_LIMIT,
					message: new AssistantMessage(TS, 'new response'),
				},
			],
			ACTIVE_TRANSCRIPT_RETENTION_LIMIT,
			ACTIVE_TRANSCRIPT_RETENTION_LIMIT,
		);
		const appendedRows = transcript.visibleRows;
		const appendedTail = appendedRows.at(-1);
		if (appendedTail?.kind !== 'message') throw new Error('Expected an appended transcript row');

		const appended = projections.reconcile(
			input({ rows: appendedRows, mutationClock: transcript.feedMutationClock }),
		);

		const appendedRowId = `generation-1:${ACTIVE_TRANSCRIPT_RETENTION_LIMIT}`;
		expect(appendedRows).toHaveLength(ACTIVE_TRANSCRIPT_RETENTION_LIMIT);
		expect(appendedRows[0]?.id).toBe(initialRows[0]?.id);
		expect(appended.renderModel.items[100]).toBe(first.renderModel.items[100]);
		expect(appended.model.items[101]).toBe(first.model.items[101]);
		expect(appended.model.indexByKey).not.toBe(first.model.indexByKey);
		expect(appended.model.indexByRowId).not.toBe(first.model.indexByRowId);
		expect(first.model.indexByRowId.has(appendedRowId)).toBe(false);
		expect(oldEndKey).toBeDefined();
		expect(first.model.indexByKey.get(oldEndKey!)).toBe(first.model.items.length - 1);
		expect(appended.model.indexByRowId.get(appendedRowId)).toBe(ACTIVE_TRANSCRIPT_RETENTION_LIMIT);
		expect(appended.model.items.at(-2)).toMatchObject({
			kind: 'transcript',
			item: { message: appendedTail.message },
		});
		expect(appended.geometry.geometryRevision).toBeGreaterThan(first.geometry.geometryRevision);
		expect(appended.geometry.keys).toEqual(appended.model.items.map((item) => item.key));
		expect(appended.geometry.estimates).toEqual(
			appended.model.items.map(estimateConversationFeedItemSize),
		);
	});

	it('never requests a global measurement reset for a same-surface count shrink', () => {
		const projections = new ConversationFeedProjectionState();
		const first = projections.reconcile(input());
		const shrunk = projections.reconcile(
			input({
				rows: rows().slice(0, 1),
				mutationClock: clock(2, { replacement: 2 }),
			}),
		);

		expect(shrunk.geometry.keys.length).toBeLessThan(first.geometry.keys.length);
		expect(shrunk.geometry.geometryRevision).toBeGreaterThan(first.geometry.geometryRevision);
		expect(shrunk.geometry.measurementReset).toBe('none');
	});

	it('reduces coalesced replacement and live append to explicit navigation', () => {
		const projections = new ConversationFeedProjectionState();
		projections.reconcile(input());
		const replaced = projections.reconcile(
			input({
				rows: [
					...rows(),
					{
						kind: 'message',
						id: 'generation-1:3',
						message: new AssistantMessage(TS, 'new'),
					},
				],
				mutationClock: clock(3, { replacement: 2, 'live-append': 3 }),
			}),
		);

		expect(replaced.geometry.mutationKinds).toEqual(new Set(['replacement', 'live-append']));
		expect(replaced.geometry.endBehavior).toBe('explicit-navigation');
	});
});

describe('Garcon Script reveal aliases', () => {
	const view = '3502b645-222b-49d2-ac39-1c91f9fb1174';
	const toolId = `garcon-script:${view}`;
	function scriptRows(): ChatDisplayRow[] {
		return [
			{ kind: 'message', id: 'shared:1', ordinal: 1, message: new UserMessage(TS, 'Synthetic prompt') },
			{
				kind: 'message', id: 'shared:2', ordinal: 2,
				message: new GarconScriptToolUseMessage(TS, toolId, { code: 'return 1' }, 'ordinary'),
			},
			{
				kind: 'message', id: 'shared:3', ordinal: 3,
				message: new ToolResultMessage(TS, toolId, {
					type: 'garcon-script-result', requestViewId: view, requestOrdinal: 2,
					status: 'error', returnKind: 'silent', effectCount: 0, code: 'SYNTAX',
				}, true),
			},
			{
				kind: 'message', id: 'shared:4', ordinal: 4,
				message: new GarconScriptUpdateMessage(
					TS, toolId, 'child:0', 'child', 'error', 1, view, 2, 'CHILD_INTERRUPTED',
				),
			},
		];
	}

	it('resolves paired script result and update row ids and DOM anchors to the command', () => {
		const controller = new ConversationFeedProjectionState();
		const base = input({ rows: scriptRows(), transcriptViewId: view, combineToolUseMessages: true });
		const collapsed = controller.reconcile(base);
		expect(collapsed.model.indexByRowId.has('shared:3')).toBe(false);
		expect(collapsed.model.indexByRowId.has('shared:4')).toBe(false);
		expect(resolveConversationVirtualTarget(collapsed.model, { kind: 'row', id: 'shared:3' }))
			.toMatchObject({ collapsedMemberRowId: 'shared:2' });
		expect(resolveConversationVirtualTarget(collapsed.model, {
			kind: 'dom-anchor', id: 'tool-result-shared:3',
		})).toMatchObject({ collapsedMemberRowId: 'shared:2' });
		expect(resolveConversationVirtualTarget(collapsed.model, { kind: 'row', id: 'shared:4' }))
			.toMatchObject({ collapsedMemberRowId: 'shared:2' });
		const expanded = controller.reconcile({
			...base,
			expandedToolMemberIds: new Set(['shared:2']),
		});
		expect(resolveConversationVirtualTarget(expanded.model, { kind: 'row', id: 'shared:3' }))
			.toEqual({ index: 3, innerRowId: 'shared:2' });
		expect(resolveConversationVirtualTarget(expanded.model, {
			kind: 'dom-anchor', id: 'tool-result-shared:3',
		})).toEqual({ index: 3, innerRowId: 'shared:2' });
	});

	it('honors explicit hide for script command reveal aliases', () => {
		const controller = new ConversationFeedProjectionState();
		const hidden = controller.reconcile(input({
			rows: scriptRows(),
			transcriptViewId: view,
			combineToolUseMessages: true,
			hiddenToolTypes: ['garcon-script-tool-use', 'garcon-script-update'],
		}));
		expect(resolveConversationVirtualTarget(hidden.model, { kind: 'row', id: 'shared:3' })).toBeUndefined();
		expect(resolveConversationVirtualTarget(hidden.model, {
			kind: 'dom-anchor', id: 'tool-result-shared:3',
		})).toBeUndefined();
	});

	it('rebuilds script pairing when the transcript view binding changes', () => {
		const controller = new ConversationFeedProjectionState();
		const rows = scriptRows();
		const first = controller.reconcile(input({ rows, transcriptViewId: view }));
		expect(first.renderModel.toolResultByUseRowId.get('shared:2')).toBeDefined();
		const otherView = '8d4e1a52-3f0c-4f3e-9c2a-6b1d7e8f9a0b';
		const changed = controller.reconcile(input({
			rows,
			transcriptViewId: otherView,
			mutationClock: clock(2, { replacement: 2 }),
		}));
		expect(changed.renderModel.toolResultByUseRowId.size).toBe(0);
		expect(changed.renderModel.scriptUpdatesByUseRowId.size).toBe(0);
	});
});

describe('Garcon Script tail invalidation', () => {
	const view = '3502b645-222b-49d2-ac39-1c91f9fb1174';
	const toolId = `garcon-script:${view}`;
	function scriptRows(): ChatDisplayRow[] {
		return [
			{ kind: 'message', id: `${view}:1`, ordinal: 1, message: new UserMessage(TS, 'Synthetic prompt') },
			{
				kind: 'message', id: `${view}:2`, ordinal: 2,
				message: new GarconScriptToolUseMessage(TS, toolId, { code: 'return 1' }, 'ordinary'),
			},
		];
	}

	it.each(['result', 'update'] as const)('invalidates paired projection and geometry for a hidden tail %s', (kind) => {
		const controller = new ConversationFeedProjectionState();
		const base = scriptRows();
		const first = controller.reconcile(input({ rows: base, transcriptViewId: view }));
		const appended: ChatDisplayRow = kind === 'result'
			? {
				kind: 'message', id: `${view}:3`, ordinal: 3,
				message: new ToolResultMessage(TS, toolId, {
					type: 'garcon-script-result', requestViewId: view, requestOrdinal: 2,
					status: 'error', returnKind: 'silent', effectCount: 0, code: 'SYNTAX',
				}, true),
			}
			: {
				kind: 'message', id: `${view}:3`, ordinal: 3,
				message: new GarconScriptUpdateMessage(
					TS, toolId, 'child:0', 'child', 'unknown', 1, view, 2, 'CHILD_RESULT_UNAVAILABLE',
				),
			};
		const config = input({
			rows: [...base, appended],
			transcriptViewId: view,
			mutationClock: clock(2, { 'live-append': 2 }),
		});
		const next = controller.reconcile(config);
		expect(next.geometry.geometryRevision).toBeGreaterThan(first.geometry.geometryRevision);
		const visible = (projection: typeof first) =>
			projection.model.items.filter((item) => item.kind === 'transcript').length;
		expect(visible(next)).toBe(visible(first));
		if (kind === 'result') {
			expect(next.renderModel.toolResultByUseRowId.get(`${view}:2`)).toBe(appended.message);
		} else {
			expect(next.renderModel.scriptUpdatesByUseRowId.get(`${view}:2`))
				.toEqual([appended.message]);
		}
		expectMatchesFullProjection(next, config);
	});
});

describe('ConversationFeedProjectionState assistant-progress filtering and geometry', () => {
	function virtualMessageTypes(projection: ReturnType<ConversationFeedProjectionState['reconcile']>): string[] {
		return projection.model.items.flatMap((item) => {
			if (item.kind === 'transcript' && item.item.kind === 'message') return [item.item.message.type];
			if (item.kind === 'tool-group') {
				return item.members.flatMap((member) => (member.item.kind === 'message' ? [member.item.message.type] : []));
			}
			return [];
		});
	}

	it('keeps assistant-progress visible with Show thinking off while hiding Thinking rows', () => {
		const feedRows: ChatDisplayRow[] = [
			{ kind: 'message', id: 'generation-1:1', ordinal: 1, message: new UserMessage(TS, 'prompt') },
			{ kind: 'message', id: 'generation-1:2', ordinal: 2, message: new ThinkingMessage(TS, 'reasoning text') },
			{ kind: 'message', id: 'generation-1:3', ordinal: 3, message: new AssistantProgressMessage(TS, 'progress words') },
			{ kind: 'message', id: 'generation-1:4', ordinal: 4, message: new AssistantMessage(TS, 'answer words') },
		];
		const controller = new ConversationFeedProjectionState();
		const hiddenConfig = input({ rows: feedRows, showThinking: false, combineToolUseMessages: true });
		const hidden = controller.reconcile(hiddenConfig);
		expect(virtualMessageTypes(hidden)).toEqual(['user-message', 'assistant-progress', 'assistant-message']);
		expectMatchesFullProjection(hidden, hiddenConfig);

		const shownConfig = input({ rows: feedRows, showThinking: true, combineToolUseMessages: true });
		const shown = controller.reconcile(shownConfig);
		expect(virtualMessageTypes(shown)).toEqual([
			'user-message',
			'thinking',
			'assistant-progress',
			'assistant-message',
		]);
		expectMatchesFullProjection(shown, shownConfig);
	});

	it('assigns progress the assistant prose estimate and leaves tool groups around it intact', () => {
		const feedRows: ChatDisplayRow[] = [
			{ kind: 'message', id: 'generation-1:1', ordinal: 1, message: new BashToolUseMessage(TS, 't1', 'pwd') },
			{ kind: 'message', id: 'generation-1:2', ordinal: 2, message: new AssistantProgressMessage(TS, 'progress between tools') },
			{ kind: 'message', id: 'generation-1:3', ordinal: 3, message: new BashToolUseMessage(TS, 't2', 'ls') },
			{ kind: 'message', id: 'generation-1:4', ordinal: 4, message: new BashToolUseMessage(TS, 't3', 'ls -la') },
		];
		const config = input({ rows: feedRows, showThinking: false, combineToolUseMessages: true });
		const projection = new ConversationFeedProjectionState().reconcile(config);
		expect(virtualMessageTypes(projection)).toEqual([
			'bash-tool-use',
			'assistant-progress',
			'bash-tool-use',
			'bash-tool-use',
		]);
		const progressIndex = projection.model.items.findIndex(
			(item) => item.kind === 'transcript' && item.item.kind === 'message' && item.item.message.type === 'assistant-progress',
		);
		expect(progressIndex).toBeGreaterThan(0);
		const progressVirtual = projection.model.items[progressIndex];
		expect(projection.geometry.estimates[progressIndex]).toBe(estimateConversationFeedItemSize(progressVirtual));
		expect(projection.geometry.estimates[progressIndex]).toBe(180 + (progressVirtual.kind === 'transcript' && progressVirtual.spacingAfter === 'transcript' ? 12 : 0));
		expectMatchesFullProjection(projection, config);
	});
});
