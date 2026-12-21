import { SidebarOrderController } from '../sidebar-order-controller.svelte';
import { SidebarOrderTestInput } from './sidebar-order-test-input.svelte';
import { createSidebarProjectCollapseStore } from '../../projects/sidebar-project-collapse.svelte';
import { describe, it, expect, onTestFinished, vi } from 'vitest';
import type { WorkflowSidebarRun, WorkflowSidebarResponse } from '$shared/workflow-types';
import { buildSidebarChatListProjection, type SidebarRowModelInput } from '../sidebar-row-model';
import { sidebarEntries, buildSidebarWorkflowRows } from '../sidebar-workflow-rows';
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
const snapshot: WorkflowSidebarResponse = {
	revision: 1,
	runIds: ['run-a', 'old'],
	hasMoreTerminal: false,
	runs: [
		run,
		manualRun({ runId: 'old', name: 'Release check', definitionId: 'other', isArchived: true }),
	],
	orders: {
		normal: ['other', 'run-a', 'owned', 'child', 'existing'],
		pinned: [],
		archived: ['old'],
	},
};
function project(query = '', options: Partial<SidebarRowModelInput> = {}, data = snapshot) {
	const chats = [
		chat('other'),
		chat('owned'),
		delegated('child', 'owned'),
		delegated('existing', 'other'),
	];
	const entries = sidebarEntries(chats, data, query, query ? new Set() : undefined);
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
		const { allChats } = sidebarEntries([local], { ...snapshot, runs: [run] }, '');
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
			const { allChats } = sidebarEntries(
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
			sidebarEntries(chats, { ...snapshot, runs: [run] }, '').allChats.find((item) => 'run' in item)
				?.approvals;
		expect(approvals(active)).toBe(1);
		expect(approvals({ ...active, linksTruncated: false })).toBe(0);
		expect(approvals({ ...active, attention: run.attention })).toBe(0);
	});

	it('projects a draft and its server confirmation once per session change without fetching runs', () => {
		const sessions = new SidebarOrderTestInput(projectionInput([chat('other')]));
		const refresh = vi.fn(async () => true);
		const merge = vi.fn(() =>
			sidebarEntries(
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
	it('uses refreshed chat order around stable run slots without reloading the snapshot', () => {
		const data = {
			...snapshot,
			runs: [manualRun(), manualRun({ runId: 'second' })],
			orders: { pinned: [], normal: ['run-a', 'a', 'second', 'b'], archived: [] },
		};
		const order = (ids: string[]) =>
			sidebarEntries(
				ids.map((id) => chat(id)),
				data,
				'',
			).allChats.map((entry) => entry.id);
		expect(order(['a', 'b'])).toEqual(['run-a', 'a', 'second', 'b']);
		expect(order(['new', 'a', 'b'])).toEqual(['new', 'run-a', 'a', 'second', 'b']);
		expect(order(['new', 'b', 'a'])).toEqual(['new', 'run-a', 'b', 'second', 'a']);
		expect(order(['new', 'b'])).toEqual(['new', 'run-a', 'second', 'b']);
	});
	it.each(['top', 'bottom'] as const)(
		'merges pin changes at the %s edge without a workflow revision change',
		(position) => {
			const data = {
				...snapshot,
				runs: [manualRun(), manualRun({ runId: 'pin', isPinned: true })],
				orders: { pinned: ['pin', 'p'], normal: ['run-a', 'a', 'b'], archived: [] },
			};
			const pinned = (id: string) => chat(id, { isPinned: true, orderGroup: 'pinned' });
			const chats = position === 'top' ? [pinned('a'), pinned('p')] : [pinned('p'), pinned('a')];
			const entries = sidebarEntries(
				[...chats, chat('new'), chat('b')],
				data,
				'',
				undefined,
				position,
			);
			expect(entries.allChats.map((entry) => entry.id)).toEqual([
				...(position === 'top' ? ['a', 'pin', 'p'] : ['pin', 'p', 'a']),
				'new',
				'run-a',
				'b',
			]);
			const unpinned = sidebarEntries(
				[chat('p'), chat('a'), chat('b')],
				data,
				'',
				undefined,
				position,
			);
			expect(unpinned.allChats.map((entry) => entry.id)).toEqual(['pin', 'p', 'run-a', 'a', 'b']);
		},
	);
	it('keeps newly archived chats at the head of their own band and ignores stale slots', () => {
		const data = {
			...snapshot,
			orders: { normal: ['gone', 'a', 'run-a', 'run-a', 'b'], pinned: [], archived: ['old'] },
		};
		const entries = sidebarEntries(
			[chat('b'), chat('a', { isArchived: true, orderGroup: 'archived' })],
			data,
			'',
		);
		expect(entries.allChats.map((entry) => entry.id)).toEqual(['run-a', 'b', 'a', 'old']);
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
		const entries = sidebarEntries(chats, snapshot, '');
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
		const entries = sidebarEntries(
			[chat('owned'), delegated('child', 'owned')],
			snapshot,
			'child',
			new Set(['child']),
		);
		const input = projectionInput(entries.allChats, {
			matchingChatIds: entries.matchingChatIds,
			collapsedProjectKeys: new Set(['delegation:run-a']),
		});
		const model = buildSidebarWorkflowRows(buildSidebarChatListProjection(input).rowModel, null);
		expect(model.rows.map((row) => row.key)).toEqual(['run:run-a', 'chat:owned', 'chat:child']);
		expect(model.actionableChatIds).toEqual(['child']);
	});
});

describe('shared drag gestures', () => {
	it('accepts a manual run move beside a chat and rejects a child or archived target', () => {
		const { allChats } = sidebarEntries([chat('other'), chat('owned')], snapshot, '');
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
		const { allChats } = sidebarEntries([chat('owned', { isArchived: true })], snapshot, '');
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
