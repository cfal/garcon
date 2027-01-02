import { describe, expect, it } from 'vitest';
import {
	AssistantMessage,
	AssistantProgressMessage,
	ThinkingMessage,
	BashToolUseMessage,
	CommandOutputMessage,
	CommandResultMessage,
	GarconScriptToolUseMessage,
	GlobToolUseMessage,
	ToolResultMessage,
	TranscriptNoticeMessage,
	UserMessage,
} from '$shared/chat-types';
import type { PendingPermissionRequest } from '$lib/types/chat';
import { conversationFeedItemLayout, type ConversationFeedRenderItem } from '$lib/chat/transcript/conversation-feed-items.js';
import { buildConversationFeedRenderModel } from '$lib/chat/transcript/conversation-feed-items.js';
import { ConversationFeedRenderModelController } from '$lib/chat/transcript/conversation-feed-render-model.js';
import {
	appendConversationVirtualTranscriptTail,
	buildConversationVirtualFeedModel,
	estimateConversationFeedItemSize,
	resolveConversationVirtualTarget,
	type ConversationEarlierBoundaryMode,
} from '../conversation-feed-virtual-items.js';

function userItem(index: number): Extract<ConversationFeedRenderItem, { kind: 'message' }> {
	const rowId = `generation-1:${index}`;
	return {
		kind: 'message',
		id: rowId,
		message: new UserMessage('2026-08-03T00:00:00.000Z', `message ${index}`),
		index,
		ordinal: index,
	};
}

function bashItem(
	index: number,
	toolId = `tool-${index}`,
): Extract<ConversationFeedRenderItem, { kind: 'message' }> {
	return {
		kind: 'message',
		id: `generation-1:${index}`,
		message: new BashToolUseMessage('2026-08-03T00:00:00.000Z', toolId, 'pwd'),
		index,
		ordinal: index,
	};
}

function build(
	transcriptItems: ConversationFeedRenderItem[],
	options: {
		combineToolUseMessages?: boolean;
		earlierBoundary?: ConversationEarlierBoundaryMode;
		expandedToolMemberIds?: ReadonlySet<string>;
		protectedVirtualKeys?: readonly string[];
		pendingPermissions?: PendingPermissionRequest[];
		scriptApprovalId?: string;
		rowAliases?: ReadonlyMap<string, string>;
		domAnchorAliases?: ReadonlyMap<string, string>;
	} = {},
) {
	return buildConversationVirtualFeedModel({
		showRefreshError: false,
		earlierBoundary: options.earlierBoundary ?? 'hidden',
		showLaterBoundary: false,
		transcriptViewId: 'view-1',
		surfaceIdentity: 'chat-1:generation-1',
		combineToolUseMessages: options.combineToolUseMessages ?? false,
		expandedToolMemberIds: options.expandedToolMemberIds ?? new Set(),
		protectedVirtualKeys: options.protectedVirtualKeys ?? [],
		transcriptItems,
		rowAliases: options.rowAliases,
		domAnchorAliases: options.domAnchorAliases,
		pendingPermissions: options.pendingPermissions ?? [],
		scriptApprovalId: options.scriptApprovalId,
	});
}

describe('conversation virtual feed model', () => {
	it('places a script approval before the end spacer without assigning it a transcript row', () => {
		const first = userItem(1);
		const model = build([first], { scriptApprovalId: 'script-request-one' });
		const approval = model.items.at(-2);
		expect(approval).toMatchObject({ kind: 'script-approval', approvalId: 'script-request-one' });
		expect(model.items.at(-1)?.kind).toBe('viewport-end-spacer');
		expect(model.indexByRowId.size).toBe(1);
		const appended = appendConversationVirtualTranscriptTail(model, 'chat-1:generation-1', [userItem(2)]);
		expect(appended?.items.at(-2)).toBe(approval);
		expect(build([first], { scriptApprovalId: 'script-request-two' }).items.at(-2)?.key)
			.not.toBe(approval?.key);
	});

	it('only a single grouped tool can rely on the group header for its status', () => {
		const first = bashItem(1);
		const options = { combineToolUseMessages: true, expandedToolMemberIds: new Set([first.id]) };
		expect(build([first], options).items[2]).toMatchObject({ singleToolHeader: true });
		expect(build([first, bashItem(2)], options).items[2]).not.toHaveProperty('singleToolHeader');
		expect(build([first], { combineToolUseMessages: false }).items[1]).not.toHaveProperty('singleToolHeader');
	});

	it('builds and expands a tool run larger than the engine argument limit', () => {
		const items = Array.from({ length: 150_000 }, (_, i) => bashItem(i + 1));
		const grouped = build(items, { combineToolUseMessages: true });
		expect(grouped.items[1]).toMatchObject({ kind: 'tool-group', expanded: false });
		const expanded = build(items, { combineToolUseMessages: true, expandedToolMemberIds: new Set([items[0].id]) });
		expect(expanded.items).toHaveLength(items.length + 3);
		expect(expanded.indexByRowId.get(items.at(-1)!.id)).toBe(items.length + 1);
	}, 30_000);

	it('routes each command output search target to its own visible row', () => {
		const rows = [1, 2].map(index => ({ ...userItem(index), message: new CommandOutputMessage(
			'2026-08-03T00:00:00.000Z', 'command-1', 'stdout', 'plain', `part ${index}`,
			{ executorId: 'local', projectPath: '/project' }, (index - 1) * 'part 1'.length,
		) }));
		const rendered = buildConversationFeedRenderModel(rows).items;
		const model = build(rendered);
		expect(model.indexByRowId.get('generation-1:2')).not.toBe(model.indexByRowId.get('generation-1:1'));
		expect(resolveConversationVirtualTarget(model, { kind: 'dom-anchor', id: 'generation-1:2' })?.innerRowId).toBe('generation-1:2');
	});

	it('rebuilds output when a result arrives without more stdout', () => {
		const output = { ...userItem(1), message: new CommandOutputMessage(
			'', 'command-1', 'stdout', 'markdown', '# heading', { executorId: 'local', projectPath: '/project' },
		) };
		const terminal = { ...userItem(2), message: new CommandResultMessage('', 'command-1', {
			outcome: 'finished', exitCode: 0, signal: null, capture: 'complete',
			cwd: { kind: 'reported', path: '/project' },
		}) };
		const controller = new ConversationFeedRenderModelController();
		const initial = controller.reconcile('chat-1:generation-1', [output]);
		expect(initial.items[0]).toMatchObject({ message: { format: 'plain' } });
		const completed = controller.reconcileDetailed('chat-1:generation-1', [output, terminal]);
		expect(completed.change.kind).toBe('rebuilt');
		expect(completed.model.items[0]).toMatchObject({ message: { format: 'markdown' } });
	});

	it('combines two ordinary tool inputs and indexes each hidden member to the summary', () => {
		const model = build([bashItem(1), bashItem(2, 'reused')], {
			combineToolUseMessages: true,
		});
		const group = model.items[1];
		expect(group).toMatchObject({ kind: 'tool-group', expanded: false });
		if (group?.kind !== 'tool-group') throw new Error('Expected a tool group');
		expect(group.members.map(({ item }) => item.id)).toEqual(['generation-1:1', 'generation-1:2']);
		expect(model.items).toHaveLength(3);
		expect(model.indexByRowId.get('generation-1:1')).toBe(1);
		expect(model.indexByRowId.get('generation-1:2')).toBe(1);
		expect(resolveConversationVirtualTarget(model, { kind: 'dom-anchor', id: 'tool-input-reused' })).toEqual({
			index: 1,
			innerRowId: group.anchorId,
			collapsedMemberRowId: 'generation-1:2',
		});
		expect(resolveConversationVirtualTarget(model, { kind: 'presentation-row', id: 'generation-1:2' })).toEqual({
			index: 1, innerRowId: group.anchorId,
		});
		expect(estimateConversationFeedItemSize(group)).toBe(36);
	});

	it('presents singleton tools as groups without crossing visible boundaries', () => {
		const model = build([bashItem(1), userItem(2), bashItem(3)], {
			combineToolUseMessages: true,
		});
		expect(model.items.filter((item) => item.kind === 'tool-group')).toHaveLength(2);
		expect(model.items.slice(1, -1).map((item) => item.kind)).toEqual([
			'tool-group',
			'transcript',
			'tool-group',
		]);
		expect(model.indexByRowId.get('generation-1:1')).toBe(1);
		expect(model.indexByRowId.get('generation-1:3')).toBe(3);
	});

	it('shows compressed-history paging only for a collapsed tool group', () => {
		const ordinary = build([userItem(1)], {
			combineToolUseMessages: true,
			earlierBoundary: 'when-collapsed',
		});
		const collapsed = build([bashItem(1)], {
			combineToolUseMessages: true,
			earlierBoundary: 'when-collapsed',
		});
		const expanded = build([bashItem(1)], {
			combineToolUseMessages: true,
			earlierBoundary: 'when-collapsed',
			expandedToolMemberIds: new Set(['generation-1:1']),
		});

		expect(ordinary.items.some((item) => item.kind === 'earlier-boundary')).toBe(false);
		expect(collapsed.items.some((item) => item.kind === 'earlier-boundary')).toBe(true);
		expect(expanded.items.some((item) => item.kind === 'earlier-boundary')).toBe(false);
	});

	it('reveals members as individually virtualized rows while retaining a stable header', () => {
		const collapsed = build([bashItem(1), bashItem(2), bashItem(3)], {
			combineToolUseMessages: true,
		});
		const expanded = build([bashItem(1), bashItem(2), bashItem(3)], {
			combineToolUseMessages: true,
			expandedToolMemberIds: new Set(['generation-1:2']),
		});
		expect(expanded.items[1]?.key).toBe(collapsed.items[1]?.key);
		expect(expanded.items.slice(1, -1).map((item) => item.kind)).toEqual([
			'tool-group',
			'transcript',
			'transcript',
			'transcript',
		]);
		expect(expanded.indexByRowId.get('generation-1:2')).toBe(3);
		expect(resolveConversationVirtualTarget(expanded, { kind: 'dom-anchor', id: 'tool-input-tool-2' })).toEqual({
			index: 3, innerRowId: 'generation-1:2',
		});
	});

	it('resolves hidden paired script rows and DOM anchors to the owning command group', () => {
		const toolId = 'garcon-script:3502b645-222b-49d2-ac39-1c91f9fb1174';
		const scriptItem = (index: number): ConversationFeedRenderItem => ({
			kind: 'message',
			id: `generation-1:${index}`,
			message: new GarconScriptToolUseMessage('2026-08-03T00:00:00.000Z', toolId, { code: 'return 1' }, 'ordinary'),
			index,
			ordinal: index,
		});
		const rowAliases = new Map([
			['generation-1:5', 'generation-1:4'],
			['generation-1:7', 'generation-1:4'],
		]);
		const domAnchorAliases = new Map([['tool-result-generation-1:5', 'generation-1:4']]);
		const collapsed = build([scriptItem(4), scriptItem(6)], {
			combineToolUseMessages: true,
			rowAliases,
			domAnchorAliases,
		});
		expect(resolveConversationVirtualTarget(collapsed, { kind: 'row', id: 'generation-1:5' })).toEqual({
			index: 1, innerRowId: 'generation-1:4', collapsedMemberRowId: 'generation-1:4',
		});
		expect(resolveConversationVirtualTarget(collapsed, { kind: 'row', id: 'generation-1:7' })).toEqual({
			index: 1, innerRowId: 'generation-1:4', collapsedMemberRowId: 'generation-1:4',
		});
		expect(resolveConversationVirtualTarget(collapsed, {
			kind: 'dom-anchor', id: 'tool-result-generation-1:5',
		})).toEqual({
			index: 1, innerRowId: 'tool-group:generation-1:4', collapsedMemberRowId: 'generation-1:4',
		});
		const expanded = build([scriptItem(4), scriptItem(6)], {
			combineToolUseMessages: true,
			expandedToolMemberIds: new Set(['generation-1:4']),
			rowAliases,
			domAnchorAliases,
		});
		expect(resolveConversationVirtualTarget(expanded, { kind: 'row', id: 'generation-1:5' })).toEqual({
			index: 2, innerRowId: 'generation-1:4',
		});
		expect(resolveConversationVirtualTarget(expanded, {
			kind: 'dom-anchor', id: 'tool-result-generation-1:5',
		})).toEqual({
			index: 2, innerRowId: 'generation-1:4',
		});
	});

	it('honors explicit hide for paired script reveal aliases', () => {
		const toolId = 'garcon-script:3502b645-222b-49d2-ac39-1c91f9fb1174';
		const other: ConversationFeedRenderItem = {
			kind: 'message',
			id: 'generation-1:4',
			message: new UserMessage('2026-08-03T00:00:00.000Z', 'synthetic'),
			index: 4,
			ordinal: 4,
		};
		const model = build([other], {
			rowAliases: new Map([['generation-1:5', 'generation-1:8']]),
			domAnchorAliases: new Map([['tool-result-generation-1:5', 'generation-1:8']]),
		});
		expect(resolveConversationVirtualTarget(model, { kind: 'row', id: 'generation-1:5' })).toBeUndefined();
		expect(resolveConversationVirtualTarget(model, {
			kind: 'dom-anchor', id: 'tool-result-generation-1:5',
		})).toBeUndefined();
		const hiddenScript = build([{
			kind: 'message',
			id: 'generation-1:9',
			message: new GarconScriptToolUseMessage('2026-08-03T00:00:00.000Z', toolId, { code: 'return 1' }, 'ordinary'),
			index: 9,
			ordinal: 9,
		}], {
			rowAliases: new Map([['generation-1:10', 'generation-1:8']]),
			domAnchorAliases: new Map([['tool-result-generation-1:10', 'generation-1:8']]),
		});
		expect(resolveConversationVirtualTarget(hiddenScript, { kind: 'row', id: 'generation-1:10' })).toBeUndefined();
	});

	it('keeps anchored permission UI between tool runs', () => {		const permission: PendingPermissionRequest = {
			chatId: 'chat-1',
			permissionOccurrenceId: 'permission-1',
			requestedTool: new BashToolUseMessage('', 'tool-2', 'pwd'),
			transcript: { transcriptViewId: 'view-1', afterOrdinal: 2 },
		};
		const model = build([bashItem(1), bashItem(2), bashItem(3), bashItem(4)], {
			combineToolUseMessages: true,
			pendingPermissions: [permission],
		});
		expect(model.items.slice(1, -1).map((item) => item.kind)).toEqual([
			'tool-group',
			'permission',
			'tool-group',
		]);
	});

	it('rejects duplicate member keys even when a collapsed group hides them', () => {
		const duplicate = { ...bashItem(2), id: 'generation-1:1' };
		expect(() => build([bashItem(1), duplicate], { combineToolUseMessages: true })).toThrow(
			'Duplicate conversation feed key',
		);
	});
	it('keeps the last DOM alias in presentation order without retargeting a durable row or an older snapshot', () => {
		const alias = 'tool-input-reused';
		const surface = 'chat-1:generation-1';
		const first = build([bashItem(1, 'reused')]);
		const collision = appendConversationVirtualTranscriptTail(first, surface, [{ ...userItem(2), id: alias }])!;
		const reused = appendConversationVirtualTranscriptTail(collision, surface, [bashItem(3, 'reused')])!;
		const target = { kind: 'dom-anchor' as const, id: alias };
		expect(resolveConversationVirtualTarget(first, target)).toEqual({ index: 1, innerRowId: 'generation-1:1' });
		expect(resolveConversationVirtualTarget(collision, target)).toEqual({ index: 2, innerRowId: alias });
		expect(resolveConversationVirtualTarget(reused, target)).toEqual({ index: 3, innerRowId: 'generation-1:3' });
		expect(resolveConversationVirtualTarget(reused, { kind: 'row', id: alias }))
			.toEqual({ index: 2, innerRowId: alias });
		expect(resolveConversationVirtualTarget(first, { kind: 'row', id: alias })).toBeUndefined();
	});

	it('builds stable key, row, and target indexes for 20,000 rows', () => {
		const model = build(Array.from({ length: 20_000 }, (_, index) => userItem(index + 1)));

		expect(model.items).toHaveLength(20_002);
		expect(model.indexByKey.size).toBe(20_002);
		expect(model.indexByRowId.size).toBe(20_000);
		expect(model.rowIdByToolAnchorId.size).toBe(0);
		expect(model.indexByRowId.get('generation-1:20000')).toBe(20_000);
		expect(resolveConversationVirtualTarget(model, { kind: 'dom-anchor', id: 'generation-1:20000' })).toEqual({
			index: 20_000,
			innerRowId: 'generation-1:20000',
		});
	});

	it('namespaces virtual identity separately from durable row identity', () => {
		const item = userItem(1);
		const first = build([item]);
		const second = buildConversationVirtualFeedModel({
			showRefreshError: false,
			earlierBoundary: 'hidden',
			showLaterBoundary: false,
			transcriptViewId: 'view-1',
			surfaceIdentity: 'chat-2:generation-1',
			combineToolUseMessages: false,
			expandedToolMemberIds: new Set(),
			protectedVirtualKeys: [],
			transcriptItems: [item],
			pendingPermissions: [],
		});

		expect(first.items[0]?.key).not.toBe(second.items[0]?.key);
		expect(first.indexByRowId.get('generation-1:1')).toBe(1);
		expect(second.indexByRowId.get('generation-1:1')).toBe(1);
	});

	it('rejects duplicate virtual keys before measurement state can be shared', () => {
		const duplicate = { ...userItem(2), id: userItem(1).id };
		expect(() => build([userItem(1), duplicate])).toThrow('Duplicate conversation feed key');
	});

	it('indexes each exact tool result occurrence in its own virtual row', () => {
		const toolRowId = 'generation-1:10';
		const resultRowId = 'generation-1:11';
		const toolItem: ConversationFeedRenderItem = {
			kind: 'message',
			id: toolRowId,
			message: new BashToolUseMessage('', 'reused-provider-id', 'pwd'),
			index: 10,
			ordinal: 10,
		};
		const resultItem: ConversationFeedRenderItem = {
			kind: 'message',
			id: resultRowId,
			message: new ToolResultMessage('', 'reused-provider-id', { raw: '/tmp' }, false),
			index: 11,
			ordinal: 11,
		};
		const model = buildConversationVirtualFeedModel({
			showRefreshError: false,
			earlierBoundary: 'hidden',
			showLaterBoundary: false,
			transcriptViewId: 'view-1',
			surfaceIdentity: 'chat-1:generation-1',
			combineToolUseMessages: false,
			expandedToolMemberIds: new Set(),
			protectedVirtualKeys: [],
			transcriptItems: [toolItem, resultItem],
			pendingPermissions: [],
		});

		expect(resolveConversationVirtualTarget(model, { kind: 'dom-anchor', id: `tool-result-${resultRowId}` })).toEqual({
			index: 2,
			innerRowId: resultRowId,
		});
		expect(model.items[2]).toMatchObject({ spacingAfter: 'none' });
		expect(estimateConversationFeedItemSize(model.items[2])).toBe(0);
	});

	it('gives visible collapsible tool results their own estimated geometry', () => {
		const tool = new GlobToolUseMessage('', 'glob-1', '**/*.ts');
		const result = new ToolResultMessage('', 'glob-1', { filenames: ['a.ts'] }, false);
		const renderModel = buildConversationFeedRenderModel([
			{ kind: 'message', id: 'generation-1:10', ordinal: 10, message: tool },
			{ kind: 'message', id: 'generation-1:11', ordinal: 11, message: result },
		]);
		const model = build(renderModel.items);

		expect(model.items[2]).toMatchObject({ spacingAfter: 'transcript' });
		expect(estimateConversationFeedItemSize(model.items[2])).toBeGreaterThan(0);
	});

	it('keeps transcript and feed controls in one unscaled coordinate system', () => {
		const transcript = build([userItem(1)]).items[1];
		const boundary = buildConversationVirtualFeedModel({
			showRefreshError: false,
			earlierBoundary: 'visible',
			showLaterBoundary: false,
			transcriptViewId: 'view-1',
			surfaceIdentity: 'chat-1:generation-1',
			combineToolUseMessages: false,
			expandedToolMemberIds: new Set(),
			protectedVirtualKeys: [],
			transcriptItems: [],
			pendingPermissions: [],
		}).items[1];

		expect(estimateConversationFeedItemSize(transcript)).toBe(124);
		expect(estimateConversationFeedItemSize(boundary)).toBe(44);
	});

	it('reserves header geometry for presented user messages', () => {
		const ordinary = build([userItem(1)]).items[1]!;
		const collapsibleItem = userItem(2);
		collapsibleItem.message = new UserMessage(
			'2026-08-03T00:00:00.000Z',
			'message 2',
			undefined,
			undefined,
			{ origin: 'cli', disclosure: 'collapsed' },
		);
		const collapsible = build([collapsibleItem]).items[1]!;
		const presentedItem = userItem(2);
		presentedItem.message = new UserMessage(
			'2026-08-03T00:00:00.000Z',
			'message 2',
			undefined,
			undefined,
			{ origin: 'cli', style: 'info' },
		);
		const presented = build([presentedItem]).items[1]!;

		expect(estimateConversationFeedItemSize(ordinary)).toBe(124);
		expect(estimateConversationFeedItemSize(collapsible)).toBe(124);
		expect(estimateConversationFeedItemSize(presented)).toBe(156);
	});

	it('bounds collapsed handoff notices while plain notices stay compact', () => {
		const plain = new TranscriptNoticeMessage(
			'2026-08-03T00:00:00.000Z',
			'Earlier chat history was small enough to carry over as context.',
			undefined,
			'History carried without compaction',
		);
		const handoff = new TranscriptNoticeMessage(
			'2026-08-03T00:00:00.000Z',
			'# Summary\n\nCarried context.',
			{ type: 'handoff-summary' },
			'Handoff summary',
		);
		const model = build([
			{ kind: 'message', id: 'generation-1:1', index: 1, ordinal: 1, message: plain },
			{ kind: 'message', id: 'generation-1:2', index: 2, ordinal: 2, message: handoff },
		]);

		expect(estimateConversationFeedItemSize(model.items[1])).toBe(64);
		expect(estimateConversationFeedItemSize(model.items[2])).toBe(242);
	});

	it('reserves compact Markdown geometry for sent and received inter-agent messages', () => {
		const sent = new TranscriptNoticeMessage('2026-08-03T00:00:00.000Z', 'Message body.', {
			type: 'inter-agent-message-outcome',
			results: [{ chatId: '1788090107980901', status: 'delivered' }],
		});
		const received = new TranscriptNoticeMessage('2026-08-03T00:00:00.000Z', 'Message body.', {
			type: 'inter-agent-message-received',
			fromChatId: '1788090107980900',
		});
		const model = build([
			{ kind: 'message', id: 'generation-1:1', index: 1, ordinal: 1, message: sent },
			{ kind: 'message', id: 'generation-1:2', index: 2, ordinal: 2, message: received },
		]);

		expect(estimateConversationFeedItemSize(model.items[1])).toBe(242);
		expect(estimateConversationFeedItemSize(model.items[2])).toBe(242);
	});

	it('reserves one compact row per recipient for multi-target messages', () => {
		const sent = new TranscriptNoticeMessage('2026-08-03T00:00:00.000Z', 'Message body.', {
			type: 'inter-agent-message-outcome',
			results: [
				{ chatId: '1788090107980901', status: 'delivered' },
				{ chatId: '1788090107980902', status: 'failed', reason: 'target-not-found' },
				{ chatId: '1788090107980903', status: 'failed', reason: 'delivery-failed' },
			],
		});
		const model = build([
			{ kind: 'message', id: 'generation-1:1', index: 1, ordinal: 1, message: sent },
		]);

		expect(estimateConversationFeedItemSize(model.items[1])).toBe(294);
	});

	it('includes viewport geometry and established floating permission spacing', () => {
		const permission: PendingPermissionRequest = {
			chatId: 'chat-1',
			permissionOccurrenceId: 'incarnation-1',
			requestedTool: new BashToolUseMessage('', 'tool-1', 'pwd'),
		};
		const model = buildConversationVirtualFeedModel({
			showRefreshError: false,
			earlierBoundary: 'hidden',
			showLaterBoundary: false,
			transcriptViewId: 'view-1',
			surfaceIdentity: 'chat-1:generation-1',
			combineToolUseMessages: false,
			expandedToolMemberIds: new Set(),
			protectedVirtualKeys: [],
			transcriptItems: [userItem(1)],
			pendingPermissions: [
				permission,
				{
					...permission,
					permissionOccurrenceId: 'incarnation-2',
				},
			],
		});

		expect(model.items.map((item) => item.kind)).toEqual([
			'viewport-start-spacer',
			'transcript',
			'permission',
			'permission',
			'viewport-end-spacer',
		]);
		expect(model.items[2]).toMatchObject({ leadingSpacing: true, spacingAfter: 'responsive-feed' });
		expect(model.items[3]).toMatchObject({ leadingSpacing: false, spacingAfter: 'none' });
		expect(estimateConversationFeedItemSize(model.items.at(-1))).toBe(16);
	});

	it('gives permission occurrences distinct virtual identities', () => {
		const first = {
			chatId: 'chat-1',
			permissionOccurrenceId: 'occurrence-1',
			requestedTool: new BashToolUseMessage('', 'tool-1', 'printf first'),
		} satisfies PendingPermissionRequest;
		const second = {
			...first,
			permissionOccurrenceId: 'occurrence-2',
			requestedTool: new BashToolUseMessage('', 'tool-2', 'printf second'),
		} satisfies PendingPermissionRequest;

		const model = buildConversationVirtualFeedModel({
			showRefreshError: false,
			earlierBoundary: 'hidden',
			showLaterBoundary: false,
			transcriptViewId: 'view-1',
			surfaceIdentity: 'chat-1:generation-1',
			combineToolUseMessages: false,
			expandedToolMemberIds: new Set(),
			protectedVirtualKeys: [],
			transcriptItems: [],
			pendingPermissions: [first, second],
		});
		const permissions = model.items.filter((item) => item.kind === 'permission');

		expect(permissions).toHaveLength(2);
		expect(new Set(permissions.map((item) => item.key)).size).toBe(2);
		expect(
			permissions.map((item) => item.kind === 'permission' && item.request.permissionOccurrenceId),
		).toEqual(['occurrence-1', 'occurrence-2']);
	});

	it('updates suffix indexes when transcript items append incrementally', () => {
		const permission: PendingPermissionRequest = {
			chatId: 'chat-1',
			permissionOccurrenceId: 'incarnation-1',
			requestedTool: new BashToolUseMessage('', 'tool-1', 'pwd'),
		};
		const model = buildConversationVirtualFeedModel({
			showRefreshError: false,
			earlierBoundary: 'hidden',
			showLaterBoundary: true,
			transcriptViewId: 'view-1',
			surfaceIdentity: 'chat-1:generation-1',
			combineToolUseMessages: false,
			expandedToolMemberIds: new Set(),
			protectedVirtualKeys: [],
			transcriptItems: [userItem(1)],
			pendingPermissions: [permission],
		});
		const priorEndKey = model.items.at(-1)!.key;
		const priorEndIndex = model.items.length - 1;
		const priorTranscriptTail = model.items[1];

		const appended = appendConversationVirtualTranscriptTail(model, 'chat-1:generation-1', [
			userItem(2),
		]);

		expect(appended?.items.map((item) => item.kind)).toEqual([
			'viewport-start-spacer',
			'transcript',
			'transcript',
			'later-boundary',
			'permission',
			'viewport-end-spacer',
		]);
		expect(appended?.items[1]).toMatchObject({ spacingAfter: 'transcript' });
		expect(appended?.items[1]).toBe(priorTranscriptTail);
		expect(appended?.items[2]).toMatchObject({ spacingAfter: 'transcript' });
		expect(appended?.indexByKey).not.toBe(model.indexByKey);
		expect(appended?.indexByRowId).not.toBe(model.indexByRowId);
		expect(appended?.rowIdByToolAnchorId).toBe(model.rowIdByToolAnchorId);
		expect(model.indexByRowId.has('generation-1:2')).toBe(false);
		expect(resolveConversationVirtualTarget(model, { kind: 'dom-anchor', id: 'generation-1:2' })).toBeUndefined();
		expect(model.indexByKey.get(priorEndKey)).toBe(priorEndIndex);
		expect(appended?.indexByKey.get(priorEndKey)).toBe(priorEndIndex + 1);
		expect(appended?.indexByRowId.get('generation-1:2')).toBe(2);
		for (const [index, item] of appended?.items.entries() ?? []) {
			expect(appended?.indexByKey.get(item.key)).toBe(index);
		}
	});
});

describe('assistant-progress in virtual feed models', () => {
	const TS = '2026-08-03T00:00:00.000Z';

	function progressItem(index: number): Extract<ConversationFeedRenderItem, { kind: 'message' }> {
		return {
			kind: 'message',
			id: `generation-1:${index}`,
			message: new AssistantProgressMessage(TS, `progress update ${index}`),
			index,
			ordinal: index,
		};
	}

	it('uses standard layout and the assistant prose height estimate', () => {
		const item = progressItem(2);
		expect(conversationFeedItemLayout(item)).toBe('standard');
		const model = build([item]);
		const assistantModel = build([
			{ ...item, message: new AssistantMessage(TS, 'answer') },
		]);
		const thinkingModel = build([
			{ ...item, message: new ThinkingMessage(TS, 'reasoning') },
		]);
		expect(estimateConversationFeedItemSize(model.items[1])).toBe(180 + 12);
		expect(estimateConversationFeedItemSize(model.items[1])).toBe(
			estimateConversationFeedItemSize(assistantModel.items[1]),
		);
		expect(estimateConversationFeedItemSize(model.items[1])).not.toBe(
			estimateConversationFeedItemSize(thinkingModel.items[1]),
		);
	});

	it('is never absorbed into tool groups and breaks tool runs like assistant text', () => {
		const model = build(
			[bashItem(1, 'bash-1'), bashItem(2, 'bash-2'), progressItem(3), bashItem(4, 'bash-4'), bashItem(5, 'bash-5')],
			{ combineToolUseMessages: true },
		);
		const toolGroups = model.items.filter((item) => item.kind === 'tool-group');
		expect(toolGroups).toHaveLength(2);
		expect(toolGroups.map((group) => group.members.map((member) => member.item.id))).toEqual([
			['generation-1:1', 'generation-1:2'],
			['generation-1:4', 'generation-1:5'],
		]);
		expect(
			model.items.filter((item) => item.kind === 'transcript' && item.item.id === 'generation-1:3'),
		).toHaveLength(1);
	});
});
