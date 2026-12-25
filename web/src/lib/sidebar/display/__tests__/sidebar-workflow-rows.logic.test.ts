import { SidebarOrderController } from '../sidebar-order-controller.svelte';
import { SidebarOrderTestInput } from './sidebar-order-test-input.svelte';
import { createSidebarProjectCollapseStore } from '../../projects/sidebar-project-collapse.svelte';
import { describe, it, expect, onTestFinished, vi } from 'vitest';
import type { WorkflowSidebarRun } from '$shared/workflow-types';
import { buildSidebarChatListProjection, type SidebarRowModelInput } from '../sidebar-row-model';
import {
	sidebarEntries,
	buildSidebarWorkflowRows,
} from '../sidebar-workflow-rows';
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
		projectPath: '/workspace',
		executorId: 'local',
		childChatIds: [],
		ownedChatIds: [],
		isArchived: false,
		isPinned: false,
		...overrides,
	};
}

const run = manualRun({
	name: 'Release check',
	definitionId: 'release',
	executorId: 'remote',
	projectPath: '/app',
	childChatIds: ['owned'],
	ownedChatIds: ['owned'],
	links: [{ operationId: 'step', attempt: 1, chatId: 'existing', attemptCount: 1 }],
});
interface SidebarRoster {
	runs: readonly WorkflowSidebarRun[];
	sidebarOrder: readonly string[];
}

const snapshot: SidebarRoster = {
	runs: [
		run,
		manualRun({ runId: 'old', name: 'Release check', definitionId: 'other', isArchived: true }),
	],
	sidebarOrder: ['other', 'run-a', 'owned', 'child', 'existing', 'old'],
};

function projectEntries(
	chats: Parameters<typeof sidebarEntries>[0],
	data: SidebarRoster,
	query: string,
	matches?: ReadonlySet<string>,
) {
	return sidebarEntries(chats, data.runs, data.sidebarOrder, query, matches);
}
function project(query = '', options: Partial<SidebarRowModelInput> = {}, data = snapshot) {
	const chats = [
		chat('other'),
		chat('owned'),
		delegated('child', 'owned'),
		delegated('existing', 'other'),
	];
	const entries = projectEntries(chats, data, query, query ? new Set() : undefined);
	const input = projectionInput(entries.allChats, {
		groupingFields: [],
		...options,
	});
	return buildSidebarWorkflowRows(
		buildSidebarChatListProjection({ ...input, ...entries }).rowModel,
		'run-a',
	);
}
describe('shared sidebar order', () => {
	for (const fields of [['executor'], ['project'], ['executor', 'project']] as const) {
		it(`keeps runs without a launch project outside ${fields.join(' and ')} groups`, () => {
			const { rows } = project(
				'',
				{ groupingFields: fields.map((field) => ({ field, enabled: true })) },
				{ ...snapshot, runs: [manualRun({ executorId: '', projectPath: '' })] },
			);
			expect(rows[0]).toMatchObject({ type: 'workflow-run', depth: 0, key: 'run:run-a' });
			const headers = rows.filter(
				(row) => row.type === 'executor-header' || row.type === 'project-header',
			);
			expect(headers.map((row) => row.type)).toEqual(fields.map((field) => `${field}-header`));
			for (const header of headers) {
				expect(header.executorId).toBe('local');
				expect(header.containsChat('run-a')).toBe(false);
				expect(header.containsChat('other')).toBe(true);
			}
		});
	}

	it.each([
		['project', 'activity'],
		['project', 'status'],
		['executor', 'activity'],
		['executor', 'status'],
	] as const)('retains ungrouped %s → %s collapse on roster refresh', (outer, inner) => {
		const store = createSidebarProjectCollapseStore();
		onTestFinished(() => store.destroy());
		const run = manualRun({ executorId: '', projectPath: '' });
		const local = chat('other', { projectPath: '' });
		const { allChats } = projectEntries([local], { ...snapshot, runs: [run] }, '');
		const rows = () => {
			const input = projectionInput(allChats, {
				groupingFields: [outer, inner].map((field) => ({ field, enabled: true })),
				collapsedProjectKeys: store.collapsedProjectKeys,
			});
			return buildSidebarWorkflowRows(buildSidebarChatListProjection(input).rowModel, null).rows;
		};
		const section = rows().find(
			(row) => row.type === 'section-header' && row.containsChat(run.runId),
		)!;
		store.setCollapsed(section.key, true);
		store.pruneGroupChoices(allChats);
		const refreshed = rows();
		expect(refreshed.find((row) => row.key === section.key)).toMatchObject({ isCollapsed: true });
		expect(refreshed.some((row) => row.type === 'workflow-run')).toBe(false);
		expect(refreshed.some((row) => row.key === 'chat:other')).toBe(true);
		store.pruneGroupChoices([local]);
		expect(store.isCollapsed(section.key)).toBe(false);
	});

	it('tracks pending receipt approvals with zero running attempts and ignores stale contacts', () => {
		const active = manualRun({
			childChatIds: ['owned'],
			ownedChatIds: ['owned'],
			links: ['owned', 'existing', 'missing', 'archived', 'settled'].map((chatId) => ({
				operationId: chatId,
				chatId,
				attempt: 1,
				attemptCount: 2,
				active: chatId !== 'settled',
			})),
		});
		const pending = { activityStatus: 'pending-user-action' } as const;
		const approvals = (run: WorkflowSidebarRun, revoked = false) => {
			const { allChats } = projectEntries(
				[
					chat('owned', pending),
					chat('existing', { activityStatus: revoked ? 'working' : 'pending-user-action' }),
					chat('archived', { ...pending, isArchived: true }),
					chat('settled', pending),
				],
				{ ...snapshot, runs: [run] },
				'',
			);
			return allChats.find((item) => 'run' in item)?.approvals;
		};
		expect(approvals(active)).toBe(2);
		expect(approvals(active, true)).toBe(1);
		expect(approvals({ ...active, status: 'completed' })).toBe(0);
		expect(approvals({ ...active, isArchived: true })).toBe(0);
	});

	it('preserves unlisted owned approvals only while running with truncated links', () => {
		const active = manualRun({
			attention: { ...run.attention, running: 1 },
			childChatIds: ['owned', 'settled'],
			ownedChatIds: ['owned', 'settled'],
			links: [{ operationId: 'old', chatId: 'settled', attempt: 1, attemptCount: 1 }],
			linksTruncated: true,
		});
		const chats = ['owned', 'settled', 'external'].map((id) =>
			chat(id, { activityStatus: 'pending-user-action' }),
		);
		const approvals = (run: WorkflowSidebarRun) =>
			projectEntries(chats, { ...snapshot, runs: [run] }, '').allChats.find((item) => 'run' in item)
				?.approvals;
		expect(approvals(active)).toBe(1);
		expect(approvals({ ...active, linksTruncated: false })).toBe(0);
		expect(approvals({ ...active, attention: run.attention })).toBe(0);
	});

	it('projects a draft and its server confirmation once per session change without fetching runs', () => {
		const sessions = new SidebarOrderTestInput(projectionInput([chat('other')]));
		const refresh = vi.fn(async () => true);
		const merge = vi.fn(() =>
			projectEntries(
				sessions.current.allChats.filter((entry) => 'orderGroup' in entry),
				snapshot,
				'',
			),
		);
		const controller = new SidebarOrderController({
			get input() {
				return { ...sessions.current, ...merge() };
			},
			write: async () => {
				throw new Error('Unexpected write');
			},
			refresh,
			sort: async () => ({ changed: false }),
			onError: () => {},
		});
		const keys = () => controller.projection.rowModel.rows.map((row) => row.key);
		expect(keys()).toEqual(['chat:other', 'run:run-a', 'run:old']);
		for (const status of ['draft', 'running'] as const) {
			sessions.current = projectionInput([chat('new', { status }), chat('other')]);
			expect(keys()).toEqual(['chat:new', 'chat:other', 'run:run-a', 'run:old']);
		}
		expect(merge).toHaveBeenCalledTimes(3);
		expect(refresh).not.toHaveBeenCalled();
		controller.destroy();
	});
	it('follows authoritative order and keeps newly arrived chats visible before refresh', () => {
		const data = {
			...snapshot,
			runs: [manualRun(), manualRun({ runId: 'second' })],
			sidebarOrder: ['run-a', 'a', 'second', 'b'],
		};
		const order = (ids: string[]) =>
			projectEntries(
				ids.map((id) => chat(id)),
				data,
				'',
			).allChats.map((entry) => entry.id);
		expect(order(['a', 'b'])).toEqual(['run-a', 'a', 'second', 'b']);
		expect(order(['new', 'a', 'b'])).toEqual(['new', 'run-a', 'a', 'second', 'b']);
		expect(order(['new', 'b', 'a'])).toEqual(['new', 'run-a', 'a', 'second', 'b']);
		expect(order(['new', 'b'])).toEqual(['new', 'run-a', 'second', 'b']);
	});
	it('uses authoritative pin order when chat records change', () => {
		const data = {
			...snapshot,
			runs: [manualRun(), manualRun({ runId: 'pin', isPinned: true })],
			sidebarOrder: ['pin', 'p', 'a', 'run-a', 'b'],
		};
		const pinned = (id: string) => chat(id, { isPinned: true, orderGroup: 'pinned' });
		const entries = projectEntries([pinned('p'), pinned('a'), chat('b')], data, '');
		expect(entries.allChats.map((entry) => entry.id)).toEqual(['pin', 'p', 'a', 'run-a', 'b']);
		const refreshed = projectEntries(
			[chat('p'), chat('a'), chat('b')],
			{ ...data, sidebarOrder: ['pin', 'p', 'run-a', 'a', 'b'] },
			'',
		);
		expect(refreshed.allChats.map((entry) => entry.id)).toEqual(['pin', 'p', 'run-a', 'a', 'b']);
	});
	it('keeps archived entries in their authoritative positions', () => {
		const data = {
			...snapshot,
			sidebarOrder: ['a', 'run-a', 'b', 'old'],
		};
		const entries = projectEntries(
			[chat('b'), chat('a', { isArchived: true, orderGroup: 'archived' })],
			data,
			'',
		);
		expect(entries.allChats.map((entry) => entry.id)).toEqual(['a', 'run-a', 'b', 'old']);
	});
	it('nests owned branches once and leaves contacted chats under their own parent', () => {
		const model = project();
		expect(model.rows.map((row) => [row.key, row.depth])).toEqual([
			['chat:other', 0],
			['chat:existing', 1],
			['run:run-a', 0],
			['chat:owned', 1],
			['chat:child', 2],
			['run:old', 0],
		]);
		expect(model.rows[2]).toMatchObject({
			selected: true,
			jumpChatIds: ['existing'],
			sortable: { reorderScopeIds: ['other', 'run-a'] },
		});
		expect(model.visibleChatIds).toEqual(['other', 'existing', 'owned', 'child']);
		expect(model.actionableChatIds).toEqual(model.visibleChatIds);
		expect(model.matchingChatIds).not.toContain('run-a');
	});
	it('uses common collapse choices and recent ordering', () => {
		const model = project('', {
			sortMode: 'recent',
			collapsedProjectKeys: new Set(['delegation:run-a']),
		});
		expect(model.rows[0]).toMatchObject({ key: 'run:run-a', isCollapsed: true });
		expect(model.visibleChatIds).toEqual(['other', 'existing']);
	});
	it('uses the primary project and executor and shared pin position', () => {
		expect(
			project('', {
				groupingFields: [
					{ field: 'executor', enabled: true },
					{ field: 'project', enabled: true },
				],
			}).rows,
		).toEqual(
			expect.arrayContaining([
				expect.objectContaining({
					type: 'project-header',
					projectPath: '/app',
					executorId: 'remote',
				}),
			]),
		);
		expect(
			project('', {}, { ...snapshot, runs: [{ ...run, isPinned: true }] }).rows[0],
		).toMatchObject({ key: 'run:run-a', sortable: { list: 'pinned' } });
	});
	it.each([
		['workflow:"Release check" is:archived', ['run:old']],
		['workflow:id:release', ['run:run-a']],
		['workflow:missing', []],
		['workflow:"Release"', []],
		['workflow:"release CHECK"', ['run:run-a', 'run:old']],
		['workflow:check', ['run:run-a', 'run:old']],
		['manual', ['run:run-a', 'run:old']],
		['run-a', ['run:run-a']],
		['workflow:', ['run:run-a', 'run:old']],
		['workflow:release is:!archived', ['run:run-a']],
	] as const)('filters %s', (query, keys) => {
		expect(project(query).rows.map((row) => row.key)).toEqual(keys);
	});

	it('agrees between status:unread matches and each run row unread flag', () => {
		const statuses = [
			'failed',
			'needs-attention',
			'awaiting-decision',
			'running',
			'completed',
			'stopped',
			'abandoned',
		] as const;
		const runs = statuses.map((status, index) =>
			manualRun({ runId: `${1700000000000001n + BigInt(index)}`, status }),
		);
		const entries = projectEntries(
			[],
			{ runs, sidebarOrder: runs.map((item) => item.runId) },
			'status:unread',
			new Set(),
		);
		const runRows = entries.allChats.filter((entry) => 'run' in entry);
		expect(entries.matchingChatIds && [...entries.matchingChatIds]).toEqual([
			runs[0].runId,
			runs[1].runId,
			runs[2].runId,
		]);
		for (const row of runRows) {
			expect(row.isUnread).toBe(entries.matchingChatIds?.has(row.id));
		}
		for (const [index, row] of runRows.entries()) {
			expect(row.createdAt).toBe(new Date(Number(runs[index].runId) / 1000).toISOString());
		}
		const fallbackRuns = [
			manualRun({ runId: 'run-non-ts', updatedAt: '2025-05-06T00:00:00.000Z' }),
		];
		const fallback = projectEntries([], { runs: fallbackRuns, sidebarOrder: ['run-non-ts'] }, '');
		const fallbackRow = fallback.allChats.find((entry) => 'run' in entry)!;
		expect(fallbackRow.createdAt).toBe('2025-05-06T00:00:00.000Z');
	});
});

describe('shared activity and branches', () => {
	it('keeps manual order on equal activity across pinned, normal and archived bands', () => {
		const sameTime = '2026-01-01T00:00:00.000Z';
		const data = {
			...snapshot,
			runs: [
				{ ...run, updatedAt: sameTime },
				manualRun({ runId: 'pin', isPinned: true }),
				manualRun({ runId: 'old', isArchived: true }),
			],
		};
		expect(project('', { sortMode: 'recent' }, data).rows.map((row) => row.key)).toEqual([
			'run:pin',
			'chat:other',
			'chat:existing',
			'run:run-a',
			'chat:owned',
			'chat:child',
			'run:old',
		]);
	});
	it('preserves attention and jump links for contacted chats without reparenting them', () => {
		const chats = [
			chat('owned', { isUnread: true }),
			delegated('child', 'owned', { isProcessing: true }),
			chat('existing'),
		];
		const entries = projectEntries(chats, snapshot, '');
		const model = buildSidebarWorkflowRows(
			buildSidebarChatListProjection(
				projectionInput(entries.allChats, {
					hideIdleDelegatedChats: true,
					collapsedProjectKeys: new Set(['delegation:run-a']),
				}),
			).rowModel,
			null,
		);
		expect(model.rows[0]).toMatchObject({
			type: 'workflow-run',
			unread: 1,
			processing: 1,
			jumpChatIds: ['existing'],
		});
		expect(model.visibleChatIds).toEqual(['existing']);
	});
	it('reveals matching children through collapsed ancestors without exposing them to bulk actions', () => {
		const entries = projectEntries(
			[chat('owned'), delegated('child', 'owned')],
			snapshot,
			'child',
			new Set(['child']),
		);
		const input = projectionInput(entries.allChats, {
			matchingChatIds: entries.matchingChatIds,
			collapseDelegatedChatsByDefault: true,
			collapsedProjectKeys: new Set(['delegation:run-a']),
		});
		const model = buildSidebarWorkflowRows(buildSidebarChatListProjection(input).rowModel, null);
		expect(model.rows.map((row) => row.key)).toEqual(['run:run-a', 'chat:owned', 'chat:child']);
		expect(model.actionableChatIds).toEqual(['child']);
	});
});

describe('shared drag gestures', () => {
	it('accepts a manual run move beside a chat and rejects a child or archived target', () => {
		const { allChats } = projectEntries([chat('other'), chat('owned')], snapshot, '');
		const controller = new SidebarOrderController({
			input: projectionInput(allChats),
			write: async () => {
				throw new Error('Unexpected write');
			},
			refresh: async () => true,
			sort: async () => ({ changed: false }),
			onError: () => {},
		});
		controller.begin('normal', 'run-a', { ids: ['other', 'run-a'] });
		const preview = (targetChatId: string) =>
			controller.preview({
				list: 'normal',
				sourceChatId: 'run-a',
				targetChatId,
				closestEdge: 'top',
			});
		expect(preview('owned')).toBe(false);
		expect(preview('old')).toBe(false);
		expect(preview('other')).toBe(true);
		expect(controller.finish('normal')).toMatchObject({
			chatId: 'run-a',
			placement: { referenceChatId: 'other', position: 'before' },
		});
		controller.destroy();
	});
	it('does not expose missing jump targets or duplicate repeated links', () => {
		const model = project(
			'',
			{},
			{
				...snapshot,
				runs: [
					{ ...run, links: [...run.links, ...run.links, { ...run.links[0], chatId: 'missing' }] },
				],
			},
		);
		expect(model.rows.find((row) => row.type === 'workflow-run')).toMatchObject({
			jumpChatIds: ['existing'],
		});
	});
	it('keeps archived groups under the correct executor and separates archived children', () => {
		const { allChats } = projectEntries([chat('owned', { isArchived: true })], snapshot, '');
		const model = buildSidebarWorkflowRows(
			buildSidebarChatListProjection(
				projectionInput(allChats, {
					groupingFields: [{ field: 'activity', enabled: true }],
					separateArchivedBranches: true,
				}),
			).rowModel,
			null,
		);
		expect(model.rows).toEqual(
			expect.arrayContaining([
				expect.objectContaining({ type: 'section-header', section: 'archived', count: 2 }),
			]),
		);
		expect(model.rows.find((row) => row.key === 'chat:owned')?.tree).toBeUndefined();
	});
});

describe('idle visibility for workflow children', () => {
	function roster() {
		const runItem = manualRun({
			childChatIds: ['idle', 'unread', 'errored', 'busy'],
			ownedChatIds: ['idle', 'unread', 'errored', 'busy', 'nested'],
		});
		const chats = [
			chat('root'),
			chat('idle'),
			chat('unread', { isUnread: true }),
			chat('errored', { isUnread: true, activityStatus: 'error' }),
			chat('busy', { isProcessing: true }),
			delegated('nested', 'idle', { isUnread: true, activityStatus: 'error' }),
		];
		const data = {
			...snapshot,
			runs: [runItem],
			sidebarOrder: ['root', runItem.runId, 'idle', 'unread', 'errored', 'busy', 'nested'],
		};
		return { chats, data };
	}

	function modelFor(options: Partial<SidebarRowModelInput> = {}) {
		const { chats, data } = roster();
		const entries = projectEntries(chats, data, '');
		const input = projectionInput(entries.allChats, {
			groupingFields: [],
			hideIdleDelegatedChats: true,
			idleDelegateVisibility: 'unread-errors',
			...options,
		});
		return buildSidebarWorkflowRows(buildSidebarChatListProjection(input).rowModel, null);
	}

	it.each([
		['never', ['root', 'busy'], ['root', 'busy'], [], ['unread', 'idle', 'errored', 'nested']],
		[
			'unread-errors',
			['root', 'idle', 'errored', 'busy', 'nested'],
			['root', 'errored', 'busy', 'nested'],
			['idle'],
			['unread'],
		],
		[
			'unread',
			['root', 'idle', 'unread', 'errored', 'busy', 'nested'],
			['root', 'unread', 'errored', 'busy', 'nested'],
			['idle'],
			[],
		],
	] as const)(
		'applies %s mode to direct run children and keeps context ancestors non-actionable',
		(idleDelegateVisibility, visibleIds, actionableIds, contextIds, absentIds) => {
			const model = modelFor({ idleDelegateVisibility });
			const rowKeys = model.rows.map((row) => row.key);

			expect(new Set(model.visibleChatIds)).toEqual(new Set(visibleIds));
			expect(new Set(model.actionableChatIds)).toEqual(new Set(actionableIds));
			expect(model.rows.find((row) => row.type === 'workflow-run')).toMatchObject({
				type: 'workflow-run',
				collapsible: true,
			});
			for (const id of contextIds) {
				const row = model.rows.find((item) => item.key === `chat:${id}`);
				expect(row).toMatchObject({ contextOnly: true });
			}
			for (const id of actionableIds.filter((id) => id !== 'root')) {
				expect(model.rows.find((item) => item.key === `chat:${id}`)).toMatchObject({
					contextOnly: false,
				});
			}
			for (const id of absentIds) expect(rowKeys).not.toContain(`chat:${id}`);
		},
	);

	it('keeps processing children inside a filtered run until the first expansion', () => {
		const preferences = {
			collapseDelegatedChatsByDefault: true,
			idleDelegateVisibility: 'never',
		} as const;
		const collapsed = modelFor(preferences);
		expect(collapsed.visibleChatIds).toEqual(['root']);
		expect(collapsed.rows.find((row) => row.type === 'workflow-run')).toMatchObject({
			isCollapsed: true,
			collapsible: true,
		});
		const expanded = modelFor({
			...preferences,
			expandedDelegationKeys: new Set(['delegation:run-a']),
		});
		expect(expanded.visibleChatIds).toEqual(['root', 'busy']);
	});

	it('keeps a selected idle run child listed while selected and hides its branch when deselected', () => {
		const runItem = manualRun({ childChatIds: ['leaf'], ownedChatIds: ['leaf'] });
		const chats = [chat('root'), chat('leaf')];
		const data = { ...snapshot, runs: [runItem], sidebarOrder: ['run-a', 'leaf', 'root'] };
		const build = (selectedChatId: string | null) => {
			const entries = projectEntries(chats, data, '');
			return buildSidebarWorkflowRows(
				buildSidebarChatListProjection(
					projectionInput(entries.allChats, {
						groupingFields: [],
						hideIdleDelegatedChats: true,
						idleDelegateVisibility: 'never',
						selectedChatId,
					}),
				).rowModel,
				null,
			);
		};
		const hidden = build(null);
		expect(hidden.rows.map((row) => row.key)).toEqual(['run:run-a', 'chat:root']);
		expect(hidden.rows.find((row) => row.type === 'workflow-run')).toMatchObject({
			collapsible: false,
		});

		const selected = build('leaf');
		expect(selected.rows.map((row) => row.key)).toEqual(['run:run-a', 'chat:leaf', 'chat:root']);
		expect(selected.rows.find((row) => row.key === 'chat:leaf')).toMatchObject({
			depth: 1,
			contextOnly: false,
		});
		expect(selected.actionableChatIds).toEqual(['leaf', 'root']);

		const again = build(null);
		expect(again.visibleChatIds).toEqual(['root']);
	});

	it('reveals hidden run children in search and lists them unfiltered in flat layout', () => {
		const { chats, data } = roster();
		const entries = projectEntries(chats, data, 'idle', new Set(['idle']));
		const searchInput = projectionInput(entries.allChats, {
			groupingFields: [],
			hideIdleDelegatedChats: true,
			matchingChatIds: entries.matchingChatIds,
			collapseDelegatedChatsByDefault: true,
			collapsedProjectKeys: new Set(['delegation:run-a']),
		});
		const searched = buildSidebarWorkflowRows(
			buildSidebarChatListProjection(searchInput).rowModel,
			null,
		);
		expect(searched.rows.map((row) => row.key)).toEqual(['run:run-a', 'chat:idle']);
		expect(searched.rows[0]).toMatchObject({ type: 'workflow-run', isCollapsed: false });
		expect(searched.actionableChatIds).toEqual(['idle']);
		expect(searched.visibleChatIds).toEqual(['idle']);

		const flat = modelFor({ nestDelegatedChats: false });
		expect(flat.rows.map((row) => row.key)).toContain('chat:idle');
		expect(flat.rows.find((row) => row.type === 'workflow-run')).toMatchObject({
			collapsible: false,
		});
		expect(flat.visibleChatIds).toContain('idle');
	});
});
