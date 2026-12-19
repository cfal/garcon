import { describe, expect, it } from 'vitest';
import type { ChatSessionRecord } from '$lib/chat/sessions/chat-session-types';
import type { WorkflowSidebarResponse, WorkflowSidebarRun } from '$shared/workflow-types';
import { sidebarRunGroupKey } from '$lib/workflows/runs/workflow-run-groups.js';
import { buildSidebarRowModel, type SidebarRowModelInput } from '../sidebar-row-model';
import { sidebarDisplayRows, sidebarTreeInset } from '../sidebar-virtual-chat-list';
import type {
	SidebarRowModel,
	SidebarVirtualRow,
	SidebarVirtualWorkflowBandRow,
	SidebarVirtualWorkflowGroupRow,
	SidebarVirtualWorkflowRunRow,
} from '../sidebar-virtual-chat-list';
import { buildSidebarWorkflowRows, type SidebarWorkflowInput } from '../sidebar-workflow-rows';
import { chat, delegated, projectionInput } from './sidebar-fixtures';

function manualRun(overrides: Partial<WorkflowSidebarRun> = {}): WorkflowSidebarRun {
	return {
		runId: 'run-a',
		name: 'Manual run',
		status: 'running',
		origin: { kind: 'manual' },
		updatedAt: '2026-01-02T00:00:00.000Z',
		journalVersion: 1,
		attention: { running: 0, awaitingDecision: 0, failed: 0, unknown: 0, budgetLimited: 0 },
		hasUnresolvedAttempts: false,
		links: [],
		linksTruncated: false,
		...overrides,
	};
}

function scheduledRun(overrides: Partial<WorkflowSidebarRun> = {}): WorkflowSidebarRun {
	return manualRun({
		runId: 'run-scheduled',
		name: 'Nightly checks',
		status: 'completed',
		definitionId: 'definition-a',
		origin: {
			kind: 'schedule',
			scheduleId: 'schedule-a',
			slotUtc: '2026-01-01T00:00:00.000Z',
		},
		updatedAt: '2026-01-03T00:00:00.000Z',
		...overrides,
	});
}

function link(chatId: string, overrides: Partial<WorkflowSidebarRun['links'][number]> = {}) {
	return { operationId: `op-${chatId}`, attempt: 1, chatId, attemptCount: 1, ...overrides };
}

interface ModelOptions {
	readonly runs?: readonly WorkflowSidebarRun[];
	readonly snapshot?: WorkflowSidebarResponse | null;
	readonly chat?: Partial<SidebarRowModelInput>;
	readonly chatModel?: SidebarRowModel;
	readonly input?: Partial<SidebarWorkflowInput>;
}

function buildModel(
	chats: readonly ChatSessionRecord[],
	options: ModelOptions = {},
): SidebarRowModel {
	const chatModel =
		options.chatModel ?? buildSidebarRowModel(projectionInput([...chats], options.chat));
	const nestDelegatedChats = options.chat?.nestDelegatedChats ?? true;
	const separateArchivedBranches = options.chat?.separateArchivedBranches ?? false;
	const snapshot =
		'snapshot' in options
			? options.snapshot
			: {
					revision: 1,
					runs: [...(options.runs ?? [])],
					hasMoreTerminal: false,
				};
	return buildSidebarWorkflowRows({
		chats: chatModel,
		allChats: chats,
		snapshot: snapshot ?? null,
		stale: false,
		filter: 'all',
		query: '',
		chatOnlyFilter: false,
		useBand: false,
		selectedChatId: null,
		selectedRunId: null,
		expandedKeys: new Set(),
		collapsedKeys: new Set(),
		nestDelegatedChats,
		separateArchivedBranches,
		...options.input,
	});
}

function keys(model: SidebarRowModel): string[] {
	return model.rows.map((row) => row.key);
}

function runRow(model: SidebarRowModel, runId: string): SidebarVirtualWorkflowRunRow {
	const row = model.rows.find((candidate) => candidate.key === `run:${runId}`);
	if (row?.type !== 'workflow-run') throw new Error(`missing run row ${runId}`);
	return row;
}

function groupRow(model: SidebarRowModel): SidebarVirtualWorkflowGroupRow {
	const row = model.rows.find((candidate): candidate is SidebarVirtualWorkflowGroupRow =>
		candidate.type === 'workflow-group',
	);
	if (!row) throw new Error('missing group row');
	return row;
}

function bandRow(model: SidebarRowModel): SidebarVirtualWorkflowBandRow {
	const row = model.rows.find((candidate): candidate is SidebarVirtualWorkflowBandRow =>
		candidate.type === 'workflow-band',
	);
	if (!row) throw new Error('missing band row');
	return row;
}

function rowByKey(model: SidebarRowModel, key: string): SidebarVirtualRow {
	const row = model.rows.find((candidate) => candidate.key === key);
	if (!row) throw new Error(`missing row ${key}`);
	return row;
}

function expectAlignedParentChild(
	rows: readonly SidebarVirtualRow[],
	parentKey: string,
	childKey: string,
): void {
	const parent = rows.find((row) => row.key === parentKey);
	const child = rows.find((row) => row.key === childKey);
	if (!parent || !child?.tree) throw new Error(`missing tree for ${childKey}`);
	expect(child.depth).toBe(parent.depth + 1);
	expect(child.tree.parentDepth).toBe(parent.depth);
	expect(child.tree.delegationDepth).toBe(child.depth);
	expect(sidebarTreeInset(child, child.tree.parentDepth)).toBe(sidebarTreeInset(parent));
	expect(sidebarTreeInset(child) - sidebarTreeInset(child, child.tree.parentDepth)).toBe(12);
}

describe('sidebar workflow projection boundaries', () => {
	it('returns the chat-only projection for Chats and matches it when All has no runs', () => {
		const chats = [
			chat('pinned', { isPinned: true }),
			chat('draft', { status: 'draft' }),
			chat('active', { lastActivityAt: '2026-01-10T00:00:00.000Z' }),
			delegated('child', 'active', { lastActivityAt: '2026-01-11T00:00:00.000Z' }),
			chat('archived', { isArchived: true }),
		];
		const chatInput = { ...projectionInput(chats, { sortMode: 'recent' }) };
		const chatModel = buildSidebarRowModel(chatInput);
		const filtered = buildModel(chats, {
			chatModel,
			chat: { sortMode: 'recent' },
			runs: [manualRun()],
			input: {
				filter: 'chats',
				query: 'release',
				chatOnlyFilter: false,
				useBand: true,
				selectedChatId: 'active',
				selectedRunId: 'run-a',
				expandedKeys: new Set(['run:run-a']),
				collapsedKeys: new Set(['workflow-band']),
			},
		});
		expect(filtered).toBe(chatModel);
		const all = buildModel(chats, { snapshot: null, chat: { sortMode: 'recent' } });
		expect(all.rows.map((row) => row.key)).toEqual(chatModel.rows.map((row) => row.key));
		expect(all.visibleChatIds).toEqual(chatModel.visibleChatIds);
		expect(all.matchingChatIds).toEqual(chatModel.matchingChatIds);
		expect(all.actionableChatIds).toEqual(chatModel.actionableChatIds);
	});

	it('does not mutate the input chat rows or snapshot runs', () => {
		const chats = [chat('root'), delegated('child', 'root')];
		const run = manualRun({ links: [link('root')] });
		const snapshot: WorkflowSidebarResponse = {
			revision: 1,
			runs: [run],
			hasMoreTerminal: false,
		};
		const chatModel = buildSidebarRowModel(projectionInput(chats));
		const originalRows = chatModel.rows.map((row) => ({ ...row }));
		const originalLinks = [...run.links];
		buildModel(chats, {
			chatModel,
			snapshot,
			input: { expandedKeys: new Set(['run:run-a']) },
		});
		expect(chatModel.rows.map((row) => row.key)).toEqual(originalRows.map((row) => row.key));
		expect(run.links).toEqual(originalLinks);
		expect(chats).toHaveLength(2);
	});

	it('drops missing matching chat IDs while keeping input order and duplicates', () => {
		const chats = [chat('alpha'), chat('beta')];
		const chatModel = buildSidebarRowModel(projectionInput(chats));
		const model = buildModel(chats, {
			chatModel: { ...chatModel, matchingChatIds: ['beta', 'missing', 'alpha', 'beta'] },
			runs: [manualRun()],
		});
		expect(model.matchingChatIds).toEqual(['beta', 'alpha', 'beta']);
	});
});

describe('sidebar workflow recent interleaving', () => {
	it('merges runs only into regular active roots by recency and preserves chat bands', () => {
		const chats = [
			chat('pinned', { isPinned: true, lastActivityAt: '2026-01-01T00:00:00.000Z' }),
			chat('draft', { status: 'draft', lastActivityAt: '2026-01-01T00:00:00.000Z' }),
			chat('newer', { lastActivityAt: '2026-01-10T00:00:00.000Z' }),
			chat('older', { lastActivityAt: '2026-01-05T00:00:00.000Z' }),
			chat('archived', { isArchived: true, lastActivityAt: '2026-01-20T00:00:00.000Z' }),
		];
		const runs = [
			manualRun({ runId: 'run-mid', updatedAt: '2026-01-07T00:00:00.000Z' }),
			manualRun({ runId: 'run-newest', updatedAt: '2026-01-15T00:00:00.000Z' }),
			manualRun({ runId: 'run-oldest', updatedAt: '2026-01-02T00:00:00.000Z' }),
		];
		const model = buildModel(chats, { runs, chat: { sortMode: 'recent' } });
		expect(keys(model)).toEqual([
			'chat:pinned',
			'chat:draft',
			'run:run-newest',
			'chat:newer',
			'run:run-mid',
			'chat:older',
			'run:run-oldest',
			'chat:archived',
		]);
	});

	it('breaks recency ties with chats in original order before runs ordered by ID', () => {
		const time = '2026-01-10T00:00:00.000Z';
		const chats = [
			chat('chat-b', { lastActivityAt: time }),
			chat('chat-a', { lastActivityAt: time }),
		];
		const runs = [
			manualRun({ runId: 'run-b', updatedAt: time }),
			manualRun({ runId: 'run-a', updatedAt: time }),
		];
		const model = buildModel(chats, { runs, chat: { sortMode: 'recent' } });
		expect(keys(model)).toEqual(['chat:chat-b', 'chat:chat-a', 'run:run-a', 'run:run-b']);
	});

	it('keeps a delegated branch together as one unit', () => {
		const chats = [
			chat('root', { lastActivityAt: '2026-01-10T00:00:00.000Z' }),
			delegated('child', 'root', { lastActivityAt: '2026-01-01T00:00:00.000Z' }),
			chat('other', { lastActivityAt: '2026-01-05T00:00:00.000Z' }),
		];
		const model = buildModel(chats, {
			runs: [manualRun({ runId: 'run-a', updatedAt: '2026-01-07T00:00:00.000Z' })],
			chat: { sortMode: 'recent' },
		});
		expect(keys(model)).toEqual(['chat:root', 'chat:child', 'run:run-a', 'chat:other']);
	});
});

describe('sidebar workflow ownership', () => {
	it('claims an eligible root with its delegated subtree and aggregates attention', () => {
		const chats = [
			chat('root', { lastActivityAt: '2026-01-10T00:00:00.000Z' }),
			delegated('child', 'root', { isUnread: true, lastActivityAt: '2026-01-11T00:00:00.000Z' }),
			delegated('leaf', 'child', {
				isProcessing: true,
				lastActivityAt: '2026-01-12T00:00:00.000Z',
			}),
			chat('other', { lastActivityAt: '2026-01-05T00:00:00.000Z' }),
		];
		const run = manualRun({
			runId: 'run-a',
			updatedAt: '2026-01-08T00:00:00.000Z',
			links: [link('root', { attemptCount: 2 })],
		});
		const collapsed = buildModel(chats, { runs: [run], chat: { sortMode: 'recent' } });
		expect(keys(collapsed)).toEqual(['run:run-a', 'chat:other']);
		const collapsedRun = runRow(collapsed, 'run-a');
		expect(collapsedRun).toMatchObject({
			collapsible: true,
			isCollapsed: true,
			unread: 1,
			processing: 1,
			jumpChatIds: [],
			selected: false,
		});
		expect(collapsedRun.containsChat('root')).toBe(true);
		expect(collapsedRun.containsChat('leaf')).toBe(true);
		expect(collapsedRun.containsChat('other')).toBe(false);
		expect(collapsed.visibleChatIds).toEqual(['other']);

		const expanded = buildModel(chats, {
			runs: [run],
			chat: { sortMode: 'recent' },
			input: { expandedKeys: new Set(['run:run-a']) },
		});
		expect(keys(expanded)).toEqual([
			'run:run-a',
			'chat:root',
			'chat:child',
			'chat:leaf',
			'chat:other',
		]);
		expect(expanded.visibleChatIds).toEqual(['root', 'child', 'leaf', 'other']);
		expect(expanded.actionableChatIds).toEqual(['root', 'child', 'leaf', 'other']);
		expect(rowByKey(expanded, 'chat:root')).toMatchObject({
			depth: 1,
			tree: { parentDepth: 0, delegationDepth: 1 },
		});
		expect(rowByKey(expanded, 'chat:child')).toMatchObject({
			depth: 2,
			tree: { parentDepth: 1, delegationDepth: 2 },
		});
	});

	it('retains ineligible, delegated and ambiguous chats in place with safe jump links', () => {
		const chats = [
			chat('pinned', { isPinned: true, lastActivityAt: '2026-01-01T00:00:00.000Z' }),
			chat('shared', { lastActivityAt: '2026-01-02T00:00:00.000Z' }),
			delegated('child', 'shared', { lastActivityAt: '2026-01-03T00:00:00.000Z' }),
			chat('archived', { isArchived: true, lastActivityAt: '2026-01-04T00:00:00.000Z' }),
		];
		const runA = manualRun({
			runId: 'run-a',
			updatedAt: '2026-01-05T00:00:00.000Z',
			links: [
				link('pinned'),
				link('shared'),
				link('child'),
				link('missing'),
				link('archived'),
			],
		});
		const runB = manualRun({
			runId: 'run-b',
			updatedAt: '2026-01-06T00:00:00.000Z',
			links: [link('shared')],
		});
		const model = buildModel(chats, { runs: [runA, runB], chat: { sortMode: 'recent' } });
		expect(keys(model)).toEqual([
			'chat:pinned',
			'run:run-b',
			'run:run-a',
			'chat:shared',
			'chat:child',
			'chat:archived',
		]);
		expect(rowByKey(model, 'chat:shared')).toMatchObject({ depth: 0 });
		const rowA = runRow(model, 'run-a');
		expect(rowA.collapsible).toBe(false);
		expect(rowA.isCollapsed).toBe(false);
		expect(rowA.jumpChatIds).toEqual(['pinned', 'shared', 'child', 'archived']);
		expect(rowA.containsChat('shared')).toBe(false);
		expect(runRow(model, 'run-b').jumpChatIds).toEqual(['shared']);
	});

	it('does not claim repeated links, draft chats or ambiguous cycles', () => {
		const chats = [
			chat('repeated'),
			chat('draft', { status: 'draft' }),
			delegated('cycle-a', 'cycle-b'),
			delegated('cycle-b', 'cycle-a'),
		];
		const run = manualRun({
			runId: 'run-a',
			links: [
				link('repeated', { operationId: 'op-1', attempt: 1 }),
				link('repeated', { operationId: 'op-2', attempt: 2 }),
				link('draft'),
				link('cycle-a'),
			],
		});
		const model = buildModel(chats, { runs: [run] });
		expect(model.rows.filter((row) => row.type === 'workflow-run')).toHaveLength(1);
		const row = runRow(model, 'run-a');
		expect(row.collapsible).toBe(false);
		expect(row.jumpChatIds).toEqual(['repeated', 'draft', 'cycle-a']);
		expect(model.visibleChatIds).toEqual(expect.arrayContaining(['repeated', 'draft', 'cycle-a']));
	});

	it('handles deep delegated branches without recursion', () => {
		const size = 1500;
		const chats = Array.from({ length: size }, (_, index) =>
			index === 0 ? chat('c0') : delegated(`c${index}`, `c${index - 1}`),
		);
		const model = buildModel(chats, {
			runs: [manualRun({ links: [link('c0')] })],
			input: { expandedKeys: new Set(['run:run-a']) },
		});
		expect(model.rows).toHaveLength(size + 1);
		expect(runRow(model, 'run-a').containsChat(`c${size - 1}`)).toBe(true);
		expect(rowByKey(model, 'chat:c0')).toMatchObject({
			depth: 1,
			tree: { parentDepth: 0, delegationDepth: 1 },
		});
		expect(rowByKey(model, 'chat:c1')).toMatchObject({
			depth: 2,
			tree: { parentDepth: 1, delegationDepth: 2 },
		});
		expect(rowByKey(model, `chat:c${size - 1}`)).toMatchObject({ depth: size });
	});

	it('keeps a separated archived delegated chat out of the visible sibling branch', () => {
		const chats = [
			chat('root', { lastActivityAt: '2026-01-01T00:00:00.000Z' }),
			delegated('c1', 'root', { lastActivityAt: '2026-01-02T00:00:00.000Z' }),
			delegated('c2', 'root', {
				isArchived: true,
				isUnread: true,
				isProcessing: true,
				lastActivityAt: '2026-02-01T00:00:00.000Z',
			}),
			chat('other', { lastActivityAt: '2026-01-15T00:00:00.000Z' }),
		];
		const chatInput = {
			nestDelegatedChats: true,
			separateArchivedBranches: true,
			sortMode: 'recent' as const,
		};
		const sorted = buildModel(chats, {
			chat: chatInput,
			runs: [manualRun({ updatedAt: '2026-01-04T00:00:00.000Z' })],
		});
		expect(keys(sorted)).toEqual([
			'chat:other',
			'run:run-a',
			'chat:root',
			'chat:c1',
			'chat:c2',
		]);
		const first = scheduledRun({
			runId: 'run-new',
			updatedAt: '2026-01-05T00:00:00.000Z',
			links: [link('root')],
		});
		const second = scheduledRun({ runId: 'run-old', updatedAt: '2026-01-04T00:00:00.000Z' });
		const grouped = buildModel(chats, {
			chat: chatInput,
			runs: [first, second],
			input: { selectedRunId: 'run-new', expandedKeys: new Set(['run:run-new']) },
		});
		expect(groupRow(grouped).count).toBe(2);
		const run = runRow(grouped, 'run-new');
		expect(run).toMatchObject({ unread: 0, processing: 0 });
		expect(run.containsChat('root')).toBe(true);
		expect(run.containsChat('c1')).toBe(true);
		expect(run.containsChat('c2')).toBe(false);
		expect(keys(grouped)).toContain('chat:c2');
	});
});

describe('sidebar workflow filters and search', () => {
	it('shows runs and only owned chat context in Workflows, including run-only workspaces', () => {
		const chats = [chat('root'), delegated('child', 'root'), chat('unrelated')];
		const run = manualRun({ links: [link('root')] });
		const model = buildModel(chats, {
			runs: [run],
			input: { filter: 'workflows', expandedKeys: new Set(['run:run-a']) },
		});
		expect(keys(model)).toEqual(['run:run-a', 'chat:root', 'chat:child']);
		expect(model.visibleChatIds).toEqual(['root', 'child']);
		const collapsed = buildModel(chats, { runs: [run], input: { filter: 'workflows' } });
		expect(keys(collapsed)).toEqual(['run:run-a']);
		const runOnly = buildModel([], { runs: [run], input: { filter: 'workflows' } });
		expect(keys(runOnly)).toEqual(['run:run-a']);
		expect(runOnly.visibleChatIds).toEqual([]);
		expect(buildModel(chats, { runs: [], input: { filter: 'workflows' } }).rows).toEqual([]);
	});

	it('permits nesting in Workflows even when band mode is enabled', () => {
		const chats = [chat('root')];
		const run = manualRun({ links: [link('root')] });
		const model = buildModel(chats, {
			runs: [run],
			input: {
				filter: 'workflows',
				useBand: true,
				expandedKeys: new Set(['run:run-a']),
			},
		});
		expect(keys(model)).toEqual(['run:run-a', 'chat:root']);
		expect(model.rows.some((row) => row.type === 'workflow-band')).toBe(false);
	});

	it('keeps pinned linked chats in place with jump links in Workflows', () => {
		const chats = [chat('pinned', { isPinned: true })];
		const model = buildModel(chats, {
			runs: [manualRun({ links: [link('pinned')] })],
			input: { filter: 'workflows' },
		});
		expect(keys(model)).toEqual(['run:run-a']);
		expect(runRow(model, 'run-a')).toMatchObject({
			collapsible: false,
			jumpChatIds: ['pinned'],
		});
		expect(runRow(model, 'run-a').containsChat('pinned')).toBe(false);
	});

	it('supplies jump links for authorized roster chats omitted by collapsed project headers', () => {
		const chats = [chat('root'), delegated('child', 'root')];
		const chatInput = {
			groupingFields: [{ field: 'project' as const, enabled: true }],
		};
		const expanded = buildSidebarRowModel(projectionInput(chats, chatInput));
		const header = expanded.rows.find((row) => row.type === 'project-header');
		if (!header) throw new Error('missing project header');
		const collapsed = buildSidebarRowModel({
			...projectionInput(chats, chatInput),
			collapsedProjectKeys: new Set([header.key]),
		});
		expect(collapsed.rows.some((row) => row.type === 'chat')).toBe(false);
		const model = buildModel(chats, {
			chatModel: collapsed,
			runs: [manualRun({ links: [link('root')] })],
			input: { filter: 'workflows' },
		});
		expect(keys(model)).toEqual(['run:run-a']);
		expect(runRow(model, 'run-a')).toMatchObject({
			collapsible: false,
			jumpChatIds: ['root'],
		});
		expect(runRow(model, 'run-a').containsChat('root')).toBe(false);
		expect(model.visibleChatIds).toEqual([]);

		const banded = buildModel(chats, {
			chatModel: collapsed,
			runs: [manualRun({ links: [link('root')] })],
			input: { useBand: true },
		});
		expect(keys(banded)).toEqual([
			'workflow-band',
			'run:run-a',
			...collapsed.rows.map((row) => row.key),
		]);
		expect(runRow(banded, 'run-a').jumpChatIds).toEqual(['root']);
	});

	it('keeps archive, delegation and search filters when falling back to roster jump links', () => {
		const chats = [
			chat('pinned', { isPinned: true }),
			chat('archived', { isArchived: true }),
			chat('parent'),
			delegated('child', 'parent'),
		];
		const chatInput = {
			groupingFields: [{ field: 'project' as const, enabled: true }],
		};
		const expanded = buildSidebarRowModel(projectionInput(chats, chatInput));
		const header = expanded.rows.find((row) => row.type === 'project-header');
		if (!header) throw new Error('missing project header');
		const collapsed = buildSidebarRowModel({
			...projectionInput(chats, chatInput),
			collapsedProjectKeys: new Set([header.key]),
		});
		const run = manualRun({
			runId: 'run-a',
			name: 'Deploy',
			links: [link('pinned'), link('archived'), link('child')],
		});
		const model = buildModel(chats, {
			chatModel: collapsed,
			runs: [run],
			input: { filter: 'workflows' },
		});
		expect(runRow(model, 'run-a')).toMatchObject({
			collapsible: false,
			jumpChatIds: ['pinned', 'archived', 'child'],
		});
		const filtered = buildModel(chats, {
			runs: [run],
			chat: { matchingChatIds: new Set() },
			input: { filter: 'workflows', query: 'deploy' },
		});
		expect(keys(filtered)).toEqual(['run:run-a']);
		expect(runRow(filtered, 'run-a').jumpChatIds).toEqual([]);
	});

	it('matches run name, ID and origin and keeps matching nested chats as expanded context', () => {
		const chats = [chat('root'), delegated('match', 'root')];
		const contextRun = manualRun({
			runId: 'run-context',
			name: 'Other work',
			updatedAt: '2026-01-05T00:00:00.000Z',
			links: [link('root')],
		});
		const matchingRun = manualRun({
			runId: 'run-deploy',
			name: 'Deploy release',
			updatedAt: '2026-01-06T00:00:00.000Z',
		});
		const model = buildModel(chats, {
			runs: [contextRun, matchingRun],
			chat: { matchingChatIds: new Set(['match']) },
			input: { query: 'match' },
		});
		expect(keys(model)).toEqual(['run:run-context', 'chat:root', 'chat:match']);
		expect(model.visibleChatIds).toEqual(['root', 'match']);
		expect(model.matchingChatIds).toEqual(['match']);
		expect(model.actionableChatIds).toEqual(['match']);

		const runModel = buildModel(chats, {
			runs: [contextRun, matchingRun],
			chat: { matchingChatIds: new Set() },
			input: { query: 'deploy' },
		});
		expect(keys(runModel)).toEqual(['run:run-deploy']);
		const originModel = buildModel(chats, {
			runs: [scheduledRun({ runId: 'run-schedule' }), matchingRun],
			chat: { matchingChatIds: new Set() },
			input: { query: 'schedule-a' },
		});
		expect(keys(originModel)).toEqual(['run:run-schedule']);
		const idModel = buildModel(chats, {
			runs: [manualRun({ runId: 'run-by-id' }), matchingRun],
			chat: { matchingChatIds: new Set() },
			input: { query: 'run-by-id' },
		});
		expect(keys(idModel)).toEqual(['run:run-by-id']);
	});

	it('never shows unrelated runs in a chat-only filter', () => {
		const chats = [chat('match')];
		const linked = manualRun({
			runId: 'run-linked',
			name: 'Other work',
			links: [link('match')],
		});
		const named = manualRun({ runId: 'run-named', name: 'match' });
		const model = buildModel(chats, {
			runs: [linked, named],
			chat: { matchingChatIds: new Set(['match']) },
			input: { query: 'match', chatOnlyFilter: true },
		});
		expect(keys(model)).toEqual(['run:run-linked', 'chat:match']);
		expect(model.matchingChatIds).toEqual(['match']);
	});
});

describe('sidebar workflow band and grouping', () => {
	it('renders a disclosable band before unchanged chat rows for manual and grouping modes', () => {
		const chats = [chat('a'), chat('b')];
		const run = manualRun({ links: [link('a')] });
		const chatInput = {
			sortMode: 'manual' as const,
			groupingFields: [{ field: 'project' as const, enabled: true }],
		};
		const chatModel = buildSidebarRowModel(projectionInput(chats, chatInput));
		const model = buildModel(chats, {
			runs: [run],
			chat: chatInput,
			input: { useBand: true },
		});
		expect(keys(model)).toEqual([
			'workflow-band',
			'run:run-a',
			...chatModel.rows.map((row) => row.key),
		]);
		expect(model.rows[0]).toMatchObject({
			type: 'workflow-band',
			key: 'workflow-band',
			depth: 0,
			count: 1,
			isCollapsed: false,
		});
		const row = runRow(model, 'run-a');
		expect(row).toMatchObject({
			depth: 1,
			collapsible: false,
			isCollapsed: false,
			jumpChatIds: ['a'],
		});
		expect(row.containsChat('a')).toBe(false);
		expect(model.visibleChatIds).toEqual(chatModel.visibleChatIds);
		expect(model.actionableChatIds).toEqual(chatModel.actionableChatIds);

		const collapsed = buildModel(chats, {
			runs: [run],
			chat: chatInput,
			input: { useBand: true, collapsedKeys: new Set(['workflow-band']) },
		});
		expect(keys(collapsed)).toEqual(['workflow-band', ...chatModel.rows.map((row) => row.key)]);
		expect(collapsed.rows[0]).toMatchObject({ isCollapsed: true });
	});

	it.each(['executor', 'project', 'activity', 'status'] as const)(
		'uses the Runs band when %s grouping is enabled',
		(field) => {
			const chats = [chat('a')];
			const model = buildModel(chats, {
				runs: [manualRun()],
				chat: {
					sortMode: 'recent',
					groupingFields: [{ field, enabled: true }],
				},
				input: { useBand: true },
			});
			expect(model.rows[0]).toMatchObject({ type: 'workflow-band' });
		},
	);

	it('groups routine successes by definition and origin source with newest name and order', () => {
		const chats = [chat('a'), chat('b')];
		const older = scheduledRun({ runId: 'run-old', updatedAt: '2026-01-01T00:00:00.000Z' });
		const newer = scheduledRun({
			runId: 'run-new',
			name: 'Nightly checks v2',
			updatedAt: '2026-01-03T00:00:00.000Z',
		});
		const model = buildModel(chats, { runs: [older, newer] });
		const group = groupRow(model);
		const identity = sidebarRunGroupKey(newer, false, false);
		expect(identity).toBeTypeOf('string');
		expect(group).toMatchObject({
			type: 'workflow-group',
			key: `run-group:${identity}`,
			depth: 0,
			name: 'Nightly checks v2',
			count: 2,
			isCollapsed: true,
			selected: false,
		});
		expect(keys(model)).toEqual([group.key, 'chat:a', 'chat:b']);
		const expanded = buildModel(chats, {
			runs: [older, newer],
			input: { expandedKeys: new Set([group.key]) },
		});
		expect(keys(expanded).slice(0, 3)).toEqual([group.key, 'run:run-new', 'run:run-old']);
		expect(rowByKey(expanded, 'run:run-new')).toMatchObject({
			depth: 1,
			tree: { parentDepth: 0, delegationDepth: 1, isLastChild: false },
		});
		expect(rowByKey(expanded, 'run:run-old')).toMatchObject({
			depth: 1,
			tree: { parentDepth: 0, delegationDepth: 1, isLastChild: true },
		});
	});

	it('keeps ineligible runs individual', () => {
		const chats = [chat('a'), chat('b', { isUnread: true })];
		const cases: {
			readonly first: WorkflowSidebarRun;
			readonly second: WorkflowSidebarRun;
			readonly input?: Partial<SidebarWorkflowInput>;
		}[] = [
			{
				first: scheduledRun({ runId: 'run-1' }),
				second: scheduledRun({ runId: 'run-2', status: 'failed' }),
			},
			{
				first: scheduledRun({ runId: 'run-1' }),
				second: scheduledRun({ runId: 'run-2', hasUnresolvedAttempts: true }),
			},
			{
				first: scheduledRun({ runId: 'run-1' }),
				second: scheduledRun({ runId: 'run-2', linksTruncated: true }),
			},
			{
				first: scheduledRun({ runId: 'run-1' }),
				second: scheduledRun({
					runId: 'run-2',
					attention: { running: 0, awaitingDecision: 1, failed: 0, unknown: 0, budgetLimited: 0 },
				}),
			},
			{
				first: scheduledRun({ runId: 'run-1' }),
				second: scheduledRun({ runId: 'run-2', origin: { kind: 'manual' } }),
			},
			{
				first: scheduledRun({ runId: 'run-1' }),
				second: scheduledRun({ runId: 'run-2', definitionId: undefined }),
			},
			{
				first: scheduledRun({ runId: 'run-1' }),
				second: scheduledRun({
					runId: 'run-2',
					origin: { kind: 'schedule', scheduleId: 'schedule-b', slotUtc: '2026-01-01T00:00:00.000Z' },
				}),
			},
			{
				first: scheduledRun({ runId: 'run-1', links: [link('b')] }),
				second: scheduledRun({ runId: 'run-2' }),
			},
		];
		for (const { first, second, input } of cases) {
			const model = buildModel(chats, { runs: [first, second], input });
			expect(model.rows.some((row) => row.type === 'workflow-group')).toBe(false);
			expect(keys(model).filter((key) => key.startsWith('run:'))).toEqual(
				expect.arrayContaining(['run:run-1', 'run:run-2']),
			);
		}
		const stale = buildModel(chats, {
			runs: [scheduledRun({ runId: 'run-1' }), scheduledRun({ runId: 'run-2' })],
			input: { stale: true },
		});
		expect(stale.rows.some((row) => row.type === 'workflow-group')).toBe(false);
		const single = buildModel(chats, { runs: [scheduledRun({ runId: 'run-1' })] });
		expect(single.rows.some((row) => row.type === 'workflow-group')).toBe(false);
	});

	it('requires complete unambiguous link evidence across the full run roster for grouping', () => {
		const chats = [chat('shared'), chat('known')];
		const sharedA = scheduledRun({ runId: 'run-shared-a', links: [link('shared')] });
		const sharedB = scheduledRun({ runId: 'run-shared-b', links: [link('shared')] });
		for (const useBand of [false, true]) {
			const model = buildModel(chats, { runs: [sharedA, sharedB], input: { useBand } });
			expect(model.rows.some((row) => row.type === 'workflow-group')).toBe(false);
			expect(keys(model)).toEqual(
				expect.arrayContaining(['run:run-shared-a', 'run:run-shared-b']),
			);
		}
		const missing = scheduledRun({ runId: 'run-missing', links: [link('ghost')] });
		const clean = scheduledRun({ runId: 'run-clean', links: [link('known')] });
		for (const useBand of [false, true]) {
			const model = buildModel(chats, { runs: [missing, clean], input: { useBand } });
			expect(model.rows.some((row) => row.type === 'workflow-group')).toBe(false);
			expect(keys(model)).toEqual(
				expect.arrayContaining(['run:run-missing', 'run:run-clean']),
			);
		}
		const visibleA = scheduledRun({
			runId: 'run-visible-a',
			name: 'Nightly A',
			links: [link('shared')],
		});
		const visibleB = scheduledRun({
			runId: 'run-visible-b',
			name: 'Nightly B',
			links: [link('known')],
		});
		const hidden = scheduledRun({
			runId: 'run-hidden',
			name: 'Other',
			links: [link('shared')],
		});
		const filtered = buildModel(chats, {
			runs: [visibleA, visibleB, hidden],
			chat: { matchingChatIds: new Set() },
			input: { query: 'nightly' },
		});
		expect(keys(filtered)).toEqual(
			expect.arrayContaining(['run:run-visible-a', 'run:run-visible-b']),
		);
		expect(keys(filtered)).not.toContain('run:run-hidden');
		expect(filtered.rows.some((row) => row.type === 'workflow-group')).toBe(false);
		const valid = buildModel(chats, {
			runs: [
				scheduledRun({ runId: 'run-x', links: [link('shared')] }),
				scheduledRun({ runId: 'run-y', links: [link('known')] }),
			],
		});
		expect(groupRow(valid).count).toBe(2);
		const fullChats = buildSidebarRowModel(projectionInput(chats));
		const visible = scheduledRun({
			runId: 'run-visible',
			name: 'Nightly',
			links: [link('shared')],
		});
		const hiddenLink = scheduledRun({
			runId: 'run-hidden-link',
			name: 'Other',
			links: [link('shared')],
		});
		const ordinary = buildModel(chats, {
			chatModel: { ...fullChats, matchingChatIds: [] },
			runs: [visible, hiddenLink],
			input: { query: 'nightly' },
		});
		expect(keys(ordinary)).toEqual(
			expect.arrayContaining(['run:run-visible', 'chat:shared', 'chat:known']),
		);
		expect(rowByKey(ordinary, 'chat:shared')).toMatchObject({ depth: 0 });
		expect(runRow(ordinary, 'run-visible')).toMatchObject({
			collapsible: false,
			jumpChatIds: ['shared'],
		});
	});

	it.each([
		{ mode: 'nested', useBand: false, nestDelegatedChats: true },
		{ mode: 'band', useBand: true, nestDelegatedChats: true },
		{ mode: 'flat nested', useBand: false, nestDelegatedChats: false },
		{ mode: 'flat band', useBand: true, nestDelegatedChats: false },
	])(
		'keeps runs linked to ambiguous cycle chats individual in $mode mode',
		({ useBand, nestDelegatedChats }) => {
			const chats = [delegated('cycle-a', 'cycle-b'), delegated('cycle-b', 'cycle-a')];
			const first = scheduledRun({ runId: 'run-a', links: [link('cycle-a')] });
			const second = scheduledRun({ runId: 'run-b', links: [link('cycle-b')] });
			const model = buildModel(chats, {
				chat: { nestDelegatedChats },
				runs: [first, second],
				input: { useBand },
			});
			expect(model.rows.some((row) => row.type === 'workflow-group')).toBe(false);
			expect(keys(model)).toEqual(
				expect.arrayContaining(['run:run-a', 'run:run-b', 'chat:cycle-a', 'chat:cycle-b']),
			);
			expect(runRow(model, 'run-a')).toMatchObject({
				collapsible: false,
				jumpChatIds: ['cycle-a'],
			});
			expect(runRow(model, 'run-b').jumpChatIds).toEqual(['cycle-b']);
			expect(runRow(model, 'run-a').containsChat('cycle-a')).toBe(false);
			if (!nestDelegatedChats) {
				expect(rowByKey(model, 'chat:cycle-a')).toMatchObject({ depth: 0 });
				expect(rowByKey(model, 'chat:cycle-b')).toMatchObject({ depth: 0 });
				const chatOnly = buildSidebarRowModel(
					projectionInput(chats, { nestDelegatedChats: false }),
				);
				for (const row of chatOnly.rows) {
					if (row.type !== 'chat') continue;
					expect([...row.reorderScopeIds].sort()).toEqual(['cycle-a', 'cycle-b']);
				}
			}
		},
	);

	it('preserves flat chat order and reorder scopes outside cycles', () => {
		const chats = [chat('first'), chat('second'), delegated('child', 'second')];
		const chatModel = buildSidebarRowModel(
			projectionInput(chats, { nestDelegatedChats: false }),
		);
		expect(chatModel.visibleChatIds).toEqual(['first', 'second', 'child']);
		expect(rowByKey(chatModel, 'chat:second')).toMatchObject({
			reorderScopeIds: ['first', 'second', 'child'],
		});
		const model = buildModel(chats, {
			chat: { nestDelegatedChats: false },
			runs: [],
		});
		expect(keys(model)).toEqual(['chat:first', 'chat:second', 'chat:child']);
	});
});

describe('sidebar workflow search-forced expansion', () => {
	it('forces a nested matching run open during search and preserves collapse when cleared', () => {
		const chats = [chat('root'), delegated('match', 'root')];
		const run = manualRun({ runId: 'run-a', links: [link('root')] });
		const collapsedKeys = new Set(['run:run-a']);
		for (const chatOnlyFilter of [false, true]) {
			const model = buildModel(chats, {
				runs: [run],
				chat: { matchingChatIds: new Set(['match']) },
				input: { query: 'match', chatOnlyFilter, collapsedKeys },
			});
			expect(keys(model)).toEqual(['run:run-a', 'chat:root', 'chat:match']);
			expect(runRow(model, 'run-a')).toMatchObject({
				isCollapsed: false,
				searchForcedOpen: true,
			});
			expect(model.visibleChatIds).toEqual(['root', 'match']);
			expect(model.matchingChatIds).toEqual(['match']);
			expect(model.actionableChatIds).toEqual(['match']);
		}
		const cleared = buildModel(chats, { runs: [run], input: { collapsedKeys } });
		expect(keys(cleared)).toEqual(['run:run-a']);
		expect(runRow(cleared, 'run-a')).toMatchObject({ isCollapsed: true });
		expect(runRow(cleared, 'run-a').searchForcedOpen).toBeUndefined();
		expect(cleared.visibleChatIds).toEqual([]);
		expect(cleared.matchingChatIds).toEqual(['root', 'match']);
	});

	it('forces matching groups open for matching runs or related chats', () => {
		const chats = [
			chat('root'),
			delegated('match', 'root'),
			chat('peer-root'),
			delegated('peer-match', 'peer-root'),
		];
		const owner = scheduledRun({
			runId: 'run-owner',
			name: 'Other owner',
			updatedAt: '2026-01-03T00:00:00.000Z',
			links: [link('root')],
		});
		const peer = scheduledRun({
			runId: 'run-peer',
			name: 'Other peer',
			updatedAt: '2026-01-01T00:00:00.000Z',
			links: [link('peer-root')],
		});
		const groupKey = groupRow(buildModel(chats, { runs: [owner, peer] })).key;
		for (const chatOnlyFilter of [false, true]) {
			const related = buildModel(chats, {
				runs: [owner, peer],
				chat: { matchingChatIds: new Set(['match', 'peer-match']) },
				input: {
					query: 'match',
					chatOnlyFilter,
					collapsedKeys: new Set([groupKey, 'run:run-owner', 'run:run-peer']),
				},
			});
			expect(keys(related)).toEqual([
				groupKey,
				'run:run-owner',
				'chat:root',
				'chat:match',
				'run:run-peer',
				'chat:peer-root',
				'chat:peer-match',
			]);
			expect(rowByKey(related, groupKey)).toMatchObject({
				isCollapsed: false,
				searchForcedOpen: true,
			});
			expect(rowByKey(related, 'run:run-owner')).toMatchObject({
				isCollapsed: false,
				searchForcedOpen: true,
			});
		}
		const namedOwner = { ...owner, name: 'Nightly owner' };
		const namedPeer = { ...peer, name: 'Nightly peer' };
		const namedGroupKey = groupRow(
			buildModel(chats, { runs: [namedOwner, namedPeer] }),
		).key;
		const named = buildModel(chats, {
			runs: [namedOwner, namedPeer],
			chat: { matchingChatIds: new Set() },
			input: {
				query: 'nightly',
				collapsedKeys: new Set([namedGroupKey, 'run:run-owner', 'run:run-peer']),
			},
		});
		expect(keys(named)).toEqual([namedGroupKey, 'run:run-owner', 'run:run-peer']);
		expect(rowByKey(named, namedGroupKey)).toMatchObject({
			isCollapsed: false,
			searchForcedOpen: true,
		});
		expect(runRow(named, 'run-owner')).toMatchObject({
			collapsible: false,
			isCollapsed: false,
		});
		expect(runRow(named, 'run-owner').searchForcedOpen).toBeUndefined();
		expect(keys(named).some((key) => key.startsWith('chat:'))).toBe(false);
		const cleared = buildModel(chats, {
			runs: [owner, peer],
			input: { collapsedKeys: new Set([groupKey, 'run:run-owner']) },
		});
		expect(keys(cleared)).toEqual([groupKey]);
		expect(groupRow(cleared)).toMatchObject({ isCollapsed: true });
		expect(groupRow(cleared).searchForcedOpen).toBeUndefined();
	});

	it('counts actionable runs once while collapsed and clears resolved decisions', () => {
		const running = { ...manualRun().attention, running: 1 };
		const project = (runs: WorkflowSidebarRun[], stale = false) => {
			const model = buildModel([], {
				runs,
				input: { stale, useBand: true, collapsedKeys: new Set(['workflow-band']) },
			});
			expect(keys(model)).toEqual(['workflow-band']);
			return bandRow(model);
		};
		const active = manualRun({ attention: running });
		const waiting = manualRun({ attention: { ...running, awaitingDecision: 2, failed: 1 } });
		expect(project([active]).actionableCount).toBeUndefined();
		expect(project([waiting])).toMatchObject({ count: 1, actionableCount: 1, isCollapsed: true });
		expect(project([waiting], true).actionableCount).toBe(1);
		expect(project([active]).actionableCount).toBeUndefined();
	});

	it('flags unresolved stopped attempts until resolution without flagging active claims', () => {
		const project = (run: WorkflowSidebarRun) =>
			bandRow(
				buildModel([], {
					runs: [run],
					input: { useBand: true, collapsedKeys: new Set(['workflow-band']) },
				}),
			);
		const active = manualRun({
			hasUnresolvedAttempts: true,
			attention: { ...manualRun().attention, running: 1 },
		});
		const stopped = manualRun({ status: 'stopped', hasUnresolvedAttempts: true });
		expect(project(active).actionableCount).toBeUndefined();
		expect(project(stopped)).toMatchObject({ count: 1, actionableCount: 1, isCollapsed: true });
		const resolved = project({ ...stopped, hasUnresolvedAttempts: false });
		expect(resolved).toMatchObject({ count: 1, isCollapsed: true });
		expect(resolved.actionableCount).toBeUndefined();
	});

	it.each(['completed', 'stopped', 'abandoned'] as const)(
		'clears historical failures and unknowns when a run becomes %s',
		(status) => {
			const attention = { ...manualRun().attention, failed: 1, unknown: 1 };
			const project = (run: WorkflowSidebarRun) =>
				bandRow(
					buildModel([], {
						runs: [run],
						input: { useBand: true, collapsedKeys: new Set(['workflow-band']) },
					}),
				);
			const live = manualRun({ attention, hasUnresolvedAttempts: true });
			expect(project(live).actionableCount).toBe(1);
			const resolved = project({ ...live, status, hasUnresolvedAttempts: status === 'abandoned' });
			expect(resolved).toMatchObject({ count: 1, isCollapsed: true });
			expect(resolved.actionableCount).toBeUndefined();
		},
	);

	it('includes blocked and failed runs and each actionable attention category', () => {
		const runs = [
			manualRun({ runId: 'blocked', status: 'needs-attention' }),
			manualRun({ runId: 'failed-run', status: 'failed' }),
			manualRun({ runId: 'decision', status: 'awaiting-decision' }),
			...['awaitingDecision', 'failed', 'unknown', 'budgetLimited'].map((runId) =>
				manualRun({ runId, attention: { ...manualRun().attention, running: 1, [runId]: 1 } }),
			),
			manualRun(),
		];
		const model = buildModel([], {
			runs,
			input: { useBand: true, collapsedKeys: new Set(['workflow-band']) },
		});
		expect(bandRow(model)).toMatchObject({ count: 8, actionableCount: 7, isCollapsed: true });
	});

	it('forces the runs band open during search and preserves collapse when cleared', () => {
		const chats = [chat('root')];
		const run = scheduledRun({ runId: 'run-1', name: 'Nightly', links: [link('root')] });
		const collapsedKeys = new Set(['workflow-band']);
		for (const chatOnlyFilter of [false, true]) {
			const model = buildModel(chats, {
				runs: [run],
				chat: { matchingChatIds: new Set(['root']) },
				input: { query: 'root', chatOnlyFilter, useBand: true, collapsedKeys },
			});
			expect(bandRow(model)).toMatchObject({
				key: 'workflow-band',
				isCollapsed: false,
				searchForcedOpen: true,
			});
			expect(keys(model)).toContain('run:run-1');
		}
		const named = buildModel(chats, {
			runs: [run],
			chat: { matchingChatIds: new Set() },
			input: { query: 'nightly', useBand: true, collapsedKeys },
		});
		expect(bandRow(named)).toMatchObject({
			isCollapsed: false,
			searchForcedOpen: true,
		});
		expect(keys(named)).toContain('run:run-1');
		const cleared = buildModel(chats, {
			runs: [run],
			input: { useBand: true, collapsedKeys },
		});
		expect(keys(cleared)).toEqual(['workflow-band', 'chat:root']);
		expect(bandRow(cleared)).toMatchObject({ isCollapsed: true });
		expect(bandRow(cleared).searchForcedOpen).toBeUndefined();
	});
});

describe('sidebar workflow tree guides', () => {
	it('aligns projected workflow nesting and delegation with the tree-guide rail cases', () => {
		const chats = [chat('root'), delegated('child', 'root'), chat('other')];
		const baseline = buildSidebarRowModel(projectionInput(chats));
		const model = buildModel(chats, {
			runs: [manualRun({ links: [link('root')] })],
			input: { expandedKeys: new Set(['run:run-a']) },
		});
		const run = rowByKey(model, 'run:run-a');
		expect(run).toMatchObject({ depth: 0 });
		expect(run.tree).toBeUndefined();
		expect(sidebarTreeInset(run)).toBe(12);
		expect(rowByKey(model, 'chat:root')).toMatchObject({
			depth: 1,
			tree: { parentDepth: 0, delegationDepth: 1 },
		});
		expect(rowByKey(model, 'chat:child')).toMatchObject({
			depth: 2,
			tree: { parentDepth: 1, delegationDepth: 2 },
		});
		expect(sidebarTreeInset(rowByKey(model, 'chat:root'))).toBe(24);
		expect(sidebarTreeInset(rowByKey(model, 'chat:child'))).toBe(36);
		expectAlignedParentChild(model.rows, 'run:run-a', 'chat:root');
		expectAlignedParentChild(model.rows, 'chat:root', 'chat:child');
		expect(rowByKey(model, 'chat:other')).toMatchObject({ depth: 0 });
		expect(rowByKey(model, 'chat:other').tree).toBeUndefined();

		const noRuns = buildModel(chats, { snapshot: null });
		expect(
			noRuns.rows.map((row) => ({ key: row.key, depth: row.depth, tree: row.tree })),
		).toEqual(
			baseline.rows.map((row) => ({ key: row.key, depth: row.depth, tree: row.tree })),
		);
		const chatsOnly = buildModel(chats, { input: { filter: 'chats' } });
		expect(
			chatsOnly.rows.map((row) => ({ key: row.key, depth: row.depth, tree: row.tree })),
		).toEqual(
			baseline.rows.map((row) => ({ key: row.key, depth: row.depth, tree: row.tree })),
		);
		expect(rowByKey(chatsOnly, 'chat:root')).toMatchObject({ depth: 0 });
		expect(rowByKey(chatsOnly, 'chat:child')).toMatchObject({
			depth: 1,
			tree: { parentDepth: 0, delegationDepth: 1 },
		});
		expect(sidebarTreeInset(rowByKey(chatsOnly, 'chat:root'))).toBe(12);
		expect(sidebarTreeInset(rowByKey(chatsOnly, 'chat:child'))).toBe(24);
	});

	it('aligns band and group nesting depth guides with parent rails', () => {
		const chats = [chat('root'), delegated('child', 'root')];
		const newer = scheduledRun({
			runId: 'run-new',
			updatedAt: '2026-01-03T00:00:00.000Z',
			links: [link('root')],
		});
		const older = scheduledRun({ runId: 'run-old', updatedAt: '2026-01-01T00:00:00.000Z' });
		const collapsed = buildModel(chats, { runs: [older, newer], input: { useBand: true } });
		const groupKey = groupRow(collapsed).key;
		const model = buildModel(chats, {
			runs: [older, newer],
			input: {
				useBand: true,
				selectedRunId: 'run-new',
				expandedKeys: new Set(['run:run-new']),
			},
		});
		expect(keys(model).slice(0, 4)).toEqual([
			'workflow-band',
			groupKey,
			'run:run-new',
			'run:run-old',
		]);
		const band = rowByKey(model, 'workflow-band');
		expect(band).toMatchObject({ depth: 0 });
		expect(band.tree).toBeUndefined();
		expect(rowByKey(model, groupKey)).toMatchObject({
			depth: 1,
			tree: { parentDepth: 0, delegationDepth: 1 },
		});
		expect(rowByKey(model, 'run:run-new')).toMatchObject({
			depth: 2,
			tree: { parentDepth: 1, delegationDepth: 2 },
		});
		expect(rowByKey(model, 'run:run-old')).toMatchObject({
			depth: 2,
			tree: { parentDepth: 1, delegationDepth: 2 },
		});
		expect(rowByKey(model, 'chat:root')).toMatchObject({
			depth: 0,
			tree: undefined,
		});
		expect(rowByKey(model, 'chat:child')).toMatchObject({
			depth: 1,
			tree: { parentDepth: 0, delegationDepth: 1 },
		});
		expect(sidebarTreeInset(band)).toBe(12);
		expect(sidebarTreeInset(rowByKey(model, groupKey))).toBe(24);
		expect(sidebarTreeInset(rowByKey(model, 'run:run-new'))).toBe(36);
		expect(sidebarTreeInset(rowByKey(model, 'run:run-old'))).toBe(36);
		expectAlignedParentChild(model.rows, 'workflow-band', groupKey);
		expectAlignedParentChild(model.rows, groupKey, 'run:run-new');
		expectAlignedParentChild(model.rows, groupKey, 'run:run-old');
		expect(runRow(model, 'run-new').jumpChatIds).toEqual(['root']);
	});

	it('aligns grouped run nesting with delegated chat guides', () => {
		const chats = [chat('root'), delegated('child', 'root')];
		const newer = scheduledRun({
			runId: 'run-new',
			updatedAt: '2026-01-03T00:00:00.000Z',
			links: [link('root')],
		});
		const older = scheduledRun({ runId: 'run-old', updatedAt: '2026-01-01T00:00:00.000Z' });
		const collapsed = buildModel(chats, { runs: [older, newer] });
		const groupKey = groupRow(collapsed).key;
		const model = buildModel(chats, {
			runs: [older, newer],
			input: {
				selectedRunId: 'run-new',
				expandedKeys: new Set(['run:run-new']),
			},
		});
		expect(keys(model).slice(0, 5)).toEqual([
			groupKey,
			'run:run-new',
			'chat:root',
			'chat:child',
			'run:run-old',
		]);
		expect(rowByKey(model, groupKey)).toMatchObject({ depth: 0 });
		expect(rowByKey(model, groupKey).tree).toBeUndefined();
		expect(rowByKey(model, 'run:run-new')).toMatchObject({
			depth: 1,
			tree: { parentDepth: 0, delegationDepth: 1 },
		});
		expect(rowByKey(model, 'chat:root')).toMatchObject({
			depth: 2,
			tree: { parentDepth: 1, delegationDepth: 2 },
		});
		expect(rowByKey(model, 'chat:child')).toMatchObject({
			depth: 3,
			tree: { parentDepth: 2, delegationDepth: 3 },
		});
		expect(sidebarTreeInset(rowByKey(model, groupKey))).toBe(12);
		expect(sidebarTreeInset(rowByKey(model, 'run:run-new'))).toBe(24);
		expect(sidebarTreeInset(rowByKey(model, 'chat:root'))).toBe(36);
		expect(sidebarTreeInset(rowByKey(model, 'chat:child'))).toBe(48);
		expectAlignedParentChild(model.rows, groupKey, 'run:run-new');
		expectAlignedParentChild(model.rows, 'run:run-new', 'chat:root');
		expectAlignedParentChild(model.rows, 'chat:root', 'chat:child');
	});

	it('projects workflow depth through sidebarDisplayRows without disturbing chat delegation', () => {
		const chats = [chat('root'), delegated('child', 'root'), chat('other')];
		const model = buildModel(chats, {
			runs: [manualRun({ links: [link('root')] })],
			input: { expandedKeys: new Set(['run:run-a']) },
		});
		expect(sidebarDisplayRows(model.rows, 'single-line')).toBe(model.rows);
		expect(model.rows.map((row) => [row.key, row.depth])).toEqual([
			['run:run-a', 0],
			['chat:root', 1],
			['chat:child', 2],
			['chat:other', 0],
		]);
		const compact = sidebarDisplayRows(model.rows, 'compact');
		expect(compact.map((row) => [row.key, row.depth])).toEqual([
			['run:run-a', 0],
			['chat:root', 0],
			['chat:child', 0],
			['chat:other', 0],
		]);
		expect(model.rows.map((row) => row.depth)).toEqual([0, 1, 2, 0]);

		const chatModel = buildSidebarRowModel(projectionInput(chats));
		expect(chatModel.rows.map((row) => [row.key, row.depth])).toEqual([
			['chat:root', 0],
			['chat:child', 1],
			['chat:other', 0],
		]);
		expect(sidebarDisplayRows(chatModel.rows, 'compact').map((row) => [row.key, row.depth])).toEqual([
			['chat:root', 0],
			['chat:child', 0],
			['chat:other', 0],
		]);

		const bandModel = buildModel([chat('root')], {
			runs: [
				scheduledRun({
					runId: 'run-1',
					updatedAt: '2026-01-03T00:00:00.000Z',
					links: [link('root')],
				}),
				scheduledRun({ runId: 'run-2', updatedAt: '2026-01-01T00:00:00.000Z' }),
			],
			input: {
				useBand: true,
				selectedRunId: 'run-1',
				expandedKeys: new Set(['run:run-1']),
			},
		});
		expect(bandModel.rows.map((row) => row.depth)).toEqual([0, 1, 2, 2, 0]);
		expect(sidebarDisplayRows(bandModel.rows, 'compact').map((row) => row.depth)).toEqual([
			0, 0, 0, 0, 0,
		]);
		expect(bandModel.rows.map((row) => row.depth)).toEqual([0, 1, 2, 2, 0]);
	});
});

describe('sidebar workflow selection and determinism', () => {
	it('reveals a selected chat through collapsed groups and runs', () => {
		const chats = [chat('root'), delegated('child', 'root')];
		const newer = scheduledRun({
			runId: 'run-new',
			updatedAt: '2026-01-03T00:00:00.000Z',
			links: [link('root')],
		});
		const older = scheduledRun({ runId: 'run-old', updatedAt: '2026-01-01T00:00:00.000Z' });
		const model = buildModel(chats, {
			runs: [newer, older],
			input: { selectedChatId: 'child' },
		});
		const group = groupRow(model);
		expect(group).toMatchObject({ isCollapsed: false, selected: true });
		expect(rowByKey(model, 'run:run-new')).toMatchObject({
			depth: 1,
			isCollapsed: false,
			selected: false,
		});
		expect(runRow(model, 'run-new').containsChat('child')).toBe(true);
		expect(keys(model)).toEqual([
			group.key,
			'run:run-new',
			'chat:root',
			'chat:child',
			'run:run-old',
		]);
		expect(rowByKey(model, 'chat:root')).toMatchObject({
			depth: 2,
			tree: { parentDepth: 1, delegationDepth: 2 },
		});
		expect(rowByKey(model, 'chat:child')).toMatchObject({
			depth: 3,
			tree: { parentDepth: 2, delegationDepth: 3 },
		});
	});

	it('reveals a selected run through a default-collapsed group and band', () => {
		const chats = [chat('root')];
		const first = scheduledRun({ runId: 'run-1', updatedAt: '2026-01-03T00:00:00.000Z' });
		const second = scheduledRun({ runId: 'run-2', updatedAt: '2026-01-01T00:00:00.000Z' });
		const banded = buildModel(chats, {
			runs: [first, second],
			input: { useBand: true, selectedRunId: 'run-1' },
		});
		expect(keys(banded).slice(0, 3)).toEqual([
			'workflow-band',
			groupRow(banded).key,
			'run:run-1',
		]);
		expect(banded.rows[0]).toMatchObject({ isCollapsed: false });
		expect(groupRow(banded)).toMatchObject({ isCollapsed: false, selected: true });
		expect(runRow(banded, 'run-1')).toMatchObject({ isCollapsed: false, selected: true });
		expect(runRow(banded, 'run-1').depth).toBe(2);
	});

	it('lets explicit collapse win over selected reveal and expansion', () => {
		const chats = [chat('root')];
		const first = scheduledRun({
			runId: 'run-1',
			updatedAt: '2026-01-03T00:00:00.000Z',
			links: [link('root')],
		});
		const second = scheduledRun({ runId: 'run-2', updatedAt: '2026-01-01T00:00:00.000Z' });
		const group = buildModel(chats, { runs: [first, second] });
		const groupKey = groupRow(group).key;
		const banded = buildModel(chats, {
			runs: [first, second],
			input: {
				useBand: true,
				selectedRunId: 'run-1',
				selectedChatId: 'root',
				collapsedKeys: new Set(['workflow-band']),
			},
		});
		expect(banded.rows[0]).toMatchObject({ isCollapsed: true });
		expect(keys(banded)).toEqual(['workflow-band', 'chat:root']);
		const collapsedGroup = buildModel(chats, {
			runs: [first, second],
			input: {
				selectedChatId: 'root',
				expandedKeys: new Set(['run:run-1', groupKey]),
				collapsedKeys: new Set([groupKey, 'run:run-1']),
			},
		});
		expect(groupRow(collapsedGroup)).toMatchObject({ isCollapsed: true, selected: true });
		expect(keys(collapsedGroup)).toEqual([groupKey]);
		const collapsedRun = buildModel(chats, {
			runs: [first, second],
			input: {
				selectedChatId: 'root',
				expandedKeys: new Set([groupKey, 'run:run-1']),
				collapsedKeys: new Set(['run:run-1']),
			},
		});
		expect(groupRow(collapsedRun).isCollapsed).toBe(false);
		expect(rowByKey(collapsedRun, 'run:run-1')).toMatchObject({
			isCollapsed: true,
			selected: false,
		});
		expect(groupRow(collapsedRun).selected).toBe(true);
		expect(keys(collapsedRun)).not.toContain('chat:root');
	});

	it('honors explicit expansion and collapse overrides for non-selected rows', () => {
		const chats = [chat('root')];
		const run = manualRun({ links: [link('root')] });
		const expanded = buildModel(chats, {
			runs: [run],
			input: { expandedKeys: new Set(['run:run-a']) },
		});
		expect(runRow(expanded, 'run-a').isCollapsed).toBe(false);
		const collapsed = buildModel(chats, {
			runs: [run],
			input: {
				expandedKeys: new Set(['run:run-a']),
				collapsedKeys: new Set(['run:run-a']),
			},
		});
		expect(runRow(collapsed, 'run-a').isCollapsed).toBe(true);
	});

	it('is deterministic across run arrival order with unique keys and chat-only actions', () => {
		const chats = [
			chat('same', { lastActivityAt: '2026-01-04T00:00:00.000Z' }),
			delegated('nested', 'same', { lastActivityAt: '2026-01-03T00:00:00.000Z' }),
			chat('other', { lastActivityAt: '2026-01-02T00:00:00.000Z' }),
		];
		const runs = [
			manualRun({
				runId: 'same',
				updatedAt: '2026-01-05T00:00:00.000Z',
				links: [link('same')],
			}),
			scheduledRun({ runId: 'run-b', updatedAt: '2026-01-01T00:00:00.000Z' }),
			scheduledRun({ runId: 'run-c', updatedAt: '2026-01-01T00:00:00.000Z' }),
			manualRun({ runId: 'run-d', updatedAt: '2026-01-06T00:00:00.000Z' }),
		];
		const input = { expandedKeys: new Set(['run:same']) };
		const first = buildModel(chats, { runs, input });
		const second = buildModel(chats, { runs: [...runs].reverse(), input });
		expect(keys(first)).toEqual(keys(second));
		expect(new Set(keys(first)).size).toBe(keys(first).length);
		expect(new Set(first.visibleChatIds).size).toBe(first.visibleChatIds.length);
		expect(first.actionableChatIds).toEqual(expect.arrayContaining(['same', 'nested', 'other']));
		expect(first.actionableChatIds.every((id) => ['same', 'nested', 'other'].includes(id))).toBe(
			true,
		);
		expect(first.visibleChatIds).toEqual(expect.arrayContaining(['same', 'nested', 'other']));
	});
});
