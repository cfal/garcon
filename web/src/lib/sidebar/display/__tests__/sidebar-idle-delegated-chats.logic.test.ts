import { describe, expect, it } from 'vitest';
import { buildSidebarRowModel } from '../sidebar-row-model';
import {
	hidesIdleDelegatedChats,
	sidebarChatIdsWithoutIdleDelegates,
} from '../sidebar-idle-delegated-chats';
import { normalizeSidebarGroupingFields, type SidebarGroupingField } from '../sidebar-preferences';
import type { SidebarVirtualChatRow } from '../sidebar-virtual-chat-list';
import { chat, delegated, projectionInput } from './sidebar-fixtures';

function selections(fields: readonly SidebarGroupingField[]) {
	return normalizeSidebarGroupingFields(fields.map((field) => ({ field, enabled: true })));
}

const working = { isProcessing: true, processingPhase: 'running' } as const;

function family() {
	return [
		chat('idle-root'),
		delegated('working-child', 'idle-root', working),
		delegated('idle-child', 'idle-root'),
		delegated('idle-middle', 'idle-root'),
		delegated('working-leaf', 'idle-middle', working),
		chat('working-root', working),
		delegated('idle-delegate', 'working-root'),
		delegated('unread-child', 'working-root', { isUnread: true, activityStatus: 'error' }),
		chat('idle-peer'),
	];
}

const hidingIdle = { groupingFields: selections([]), hideIdleDelegatedChats: true } as const;

function chatRow(rows: readonly { type: string }[], id: string): SidebarVirtualChatRow | undefined {
	return rows.find(
		(row): row is SidebarVirtualChatRow =>
			row.type === 'chat' && (row as SidebarVirtualChatRow).chat.id === id,
	);
}

describe('sidebar idle delegated chat filtering', () => {
	it('keeps every top-level chat and lists working delegates and unread errors by default', () => {
		const model = buildSidebarRowModel(projectionInput(family(), hidingIdle));
		expect(model.visibleChatIds).toEqual([
			'idle-root',
			'working-child',
			'idle-middle',
			'working-leaf',
			'working-root',
			'unread-child',
			'idle-peer',
		]);
		expect(model.actionableChatIds).toEqual([
			'idle-root',
			'working-child',
			'working-leaf',
			'working-root',
			'unread-child',
			'idle-peer',
		]);
		expect(chatRow(model.rows, 'idle-root')).toMatchObject({
			contextOnly: false,
			branch: { descendants: 4, processing: 2 },
		});
		expect(chatRow(model.rows, 'idle-middle')).toMatchObject({
			contextOnly: true,
			reorderScopeIds: [],
		});
	});

	it.each([
		['never', []],
		['unread-errors', ['failed']],
		['unread', ['failed', 'finished', 'unknown']],
	] as const)('filters idle delegates in %s mode without changing branch counts', (mode, idle) => {
		const chats = [
			chat('root'),
			delegated('working', 'root', { ...working, isUnread: true }),
			delegated('selected', 'root', { isUnread: true }),
			delegated('failed', 'root', { isUnread: true, activityStatus: 'error' }),
			delegated('finished', 'root', { isUnread: true, activityStatus: 'complete' }),
			delegated('unknown', 'root', { isUnread: true }),
			delegated('reviewed', 'root', { activityStatus: 'error' }),
		];
		const model = buildSidebarRowModel(
			projectionInput(chats, {
				...hidingIdle,
				idleDelegateVisibility: mode,
				selectedChatId: 'selected',
			}),
		);
		expect(model.visibleChatIds).toEqual(['root', 'working', 'selected', ...idle]);
		expect(chatRow(model.rows, 'root')?.branch).toMatchObject({
			descendants: 6,
			processing: 1,
			unread: 5,
		});
	});

	it('keeps an unread error under a context parent until reviewed and deselected', () => {
		const failed = delegated('failed', 'finished', { isUnread: true, activityStatus: 'error' });
		const chats = [
			chat('root'),
			delegated('finished', 'root', { isUnread: true, activityStatus: 'complete' }),
			failed,
		];
		const input = projectionInput(chats, hidingIdle);
		const initial = buildSidebarRowModel(input);
		expect(initial.visibleChatIds).toEqual(['root', 'finished', 'failed']);
		expect(initial.actionableChatIds).toEqual(['root', 'failed']);
		failed.isUnread = false;
		const selected = buildSidebarRowModel({ ...input, selectedChatId: failed.id });
		expect(selected.visibleChatIds).toEqual(initial.visibleChatIds);
		expect(buildSidebarRowModel(input).visibleChatIds).toEqual(['root']);
	});

	it('treats promoted branches and missing-parent chats as top level', () => {
		const chats = [
			chat('root'),
			delegated('archived-idle', 'root', { isArchived: true, orderGroup: 'archived' }),
			delegated('orphan', 'missing'),
		];
		const separated = buildSidebarRowModel(
			projectionInput(chats, { ...hidingIdle, separateArchivedBranches: true }),
		);
		expect(separated.visibleChatIds).toEqual(['root', 'orphan', 'archived-idle']);
		const nested = buildSidebarRowModel(projectionInput(chats, hidingIdle));
		expect(nested.visibleChatIds).toEqual(['root', 'orphan']);
		const cycle = buildSidebarRowModel(
			projectionInput([delegated('a', 'b'), delegated('b', 'a')], hidingIdle),
		);
		expect(cycle.visibleChatIds).toEqual(['a']);
	});

	it('keeps the selected delegate listed after its turn ends', () => {
		const model = buildSidebarRowModel(
			projectionInput(family(), { ...hidingIdle, selectedChatId: 'idle-delegate' }),
		);
		expect(model.visibleChatIds.slice(4)).toEqual([
			'working-root',
			'idle-delegate',
			'unread-child',
			'idle-peer',
		]);
		expect(chatRow(model.rows, 'idle-delegate')?.contextOnly).toBe(false);
	});

	it('keeps an idle selected delegate beneath idle delegated ancestors as context', () => {
		const model = buildSidebarRowModel(
			projectionInput([...family(), delegated('quiet-leaf', 'idle-delegate')], {
				...hidingIdle,
				selectedChatId: 'quiet-leaf',
			}),
		);
		expect(model.visibleChatIds.slice(4)).toEqual([
			'working-root',
			'idle-delegate',
			'quiet-leaf',
			'unread-child',
			'idle-peer',
		]);
		expect(chatRow(model.rows, 'idle-delegate')?.contextOnly).toBe(true);
		expect(chatRow(model.rows, 'quiet-leaf')?.contextOnly).toBe(false);
	});

	it('applies only to the nested layout', () => {
		const model = buildSidebarRowModel(
			projectionInput(family(), { ...hidingIdle, nestDelegatedChats: false }),
		);
		expect(model.visibleChatIds).toHaveLength(family().length);
		expect(
			hidesIdleDelegatedChats({ nestDelegatedChats: false, hideIdleDelegatedChats: true }),
		).toBe(false);
	});

	it('lets a search cover the full roster', () => {
		const model = buildSidebarRowModel(
			projectionInput(family(), { ...hidingIdle, matchingChatIds: new Set(['idle-child']) }),
		);
		expect(model.visibleChatIds).toEqual(['idle-root', 'idle-child']);
		expect(model.actionableChatIds).toEqual(['idle-child']);
	});

	it('applies both manual choices to filtered branches', () => {
		const input = projectionInput(family(), hidingIdle);
		expect(buildSidebarRowModel(input).visibleChatIds).toContain('working-leaf');
		const collapsed = buildSidebarRowModel({
			...input,
			collapsedProjectKeys: new Set(['delegation:idle-root']),
		});
		const expanded = buildSidebarRowModel({
			...input,
			collapseDelegatedChatsByDefault: true,
			expandedDelegationKeys: new Set(['delegation:working-root']),
		});
		expect(collapsed.visibleChatIds).toEqual([
			'idle-root',
			'working-root',
			'unread-child',
			'idle-peer',
		]);
		expect(expanded.visibleChatIds).toEqual(collapsed.visibleChatIds);
		expect(chatRow(expanded.rows, 'idle-root')?.branch).toMatchObject({
			isCollapsed: true,
			processing: 2,
		});
	});

	it('counts listed chats in group headers and keeps headers collapsible', () => {
		const chats = [
			...family(),
			chat('other', { projectPath: '/other' }),
			delegated('other-idle', 'other', { projectPath: '/other' }),
		];
		const input = projectionInput(chats, {
			...hidingIdle,
			groupingFields: selections(['project']),
		});
		const model = buildSidebarRowModel(input);
		const headers = model.rows.filter((row) => row.type === 'project-header');
		expect(headers.map((row) => 'count' in row && row.count)).toEqual([1, 6]);
		const collapsed = buildSidebarRowModel({
			...input,
			collapsedProjectKeys: new Set([headers[0].key]),
		});
		expect(collapsed.visibleChatIds).not.toContain('other');
	});

	it('offers branch toggles only where they change the listed rows', () => {
		const chats = [chat('quiet-parent'), delegated('quiet-child', 'quiet-parent'), ...family()];
		const model = buildSidebarRowModel(projectionInput(chats, hidingIdle));
		expect(chatRow(model.rows, 'quiet-parent')?.branch).toMatchObject({
			descendants: 1,
			collapsible: false,
		});
		expect(chatRow(model.rows, 'working-root')?.branch?.collapsible).toBe(true);
		const unfiltered = buildSidebarRowModel(
			projectionInput(chats, { ...hidingIdle, hideIdleDelegatedChats: false }),
		);
		expect(chatRow(unfiltered.rows, 'quiet-parent')?.branch?.collapsible).toBe(true);
		const search = buildSidebarRowModel(
			projectionInput(chats, { ...hidingIdle, matchingChatIds: new Set(['quiet-child']) }),
		);
		expect(chatRow(search.rows, 'quiet-parent')?.branch?.collapsible).toBe(false);
	});

	it.each(['never', 'unread-errors', 'unread'] as const)(
		'collapses filtered branches by default in %s mode and reveals search matches',
		(idleDelegateVisibility) => {
			const input = projectionInput(family(), {
				...hidingIdle,
				idleDelegateVisibility,
				collapseDelegatedChatsByDefault: true,
			});
			expect(buildSidebarRowModel(input).visibleChatIds).toEqual([
				'idle-root',
				'working-root',
				'idle-peer',
			]);
			const search = buildSidebarRowModel({ ...input, matchingChatIds: new Set(['working-leaf']) });
			expect(search.visibleChatIds).toEqual(['idle-root', 'idle-middle', 'working-leaf']);
		},
	);

	it('selects top-level, working, unread error, and selected chats', () => {
		const topLevel = new Set(['idle-root', 'working-root', 'idle-peer']);
		expect([
			...sidebarChatIdsWithoutIdleDelegates(family(), (id) => topLevel.has(id), 'idle-child'),
		]).toEqual([
			'idle-root',
			'working-child',
			'idle-child',
			'working-leaf',
			'working-root',
			'unread-child',
			'idle-peer',
		]);
	});

	it.each(['never', 'unread-errors', 'unread'] as const)(
		'keeps a non-processing delegate awaiting user action in %s mode until resolved idle',
		(idleDelegateVisibility) => {
			const isTopLevel = (id: string) => id === 'root';
			let approval = delegated('approval', 'root', {
				isProcessing: false,
				isUnread: false,
				activityStatus: 'pending-user-action',
			});
			const listed = () => [
				...sidebarChatIdsWithoutIdleDelegates([approval], isTopLevel, null, idleDelegateVisibility),
			];
			expect(listed()).toEqual(['approval']);
			approval = { ...approval, activityStatus: 'working' };
			expect(listed()).toEqual([]);
		},
	);
});
