import { describe, expect, it } from 'vitest';
import {
	buildSidebarRowModel,
	sidebarGroupCollapseKey,
	sidebarProjectKey,
} from '../sidebar-row-model';
import { SIDEBAR_GROUPING_FIELDS } from '../sidebar-preferences';
import { sidebarChatInset, sidebarHeaderInset } from '../sidebar-virtual-chat-list';
import { chat, delegated, projectionInput } from './sidebar-fixtures';

const groupingFields = SIDEBAR_GROUPING_FIELDS.map((field) => ({ field, enabled: true }));

describe('inherited delegated grouping', () => {
	it('omits identical fields recursively without changing scope identities or bands', () => {
		const model = buildSidebarRowModel(
			projectionInput(
				[chat('parent'), delegated('child', 'parent'), delegated('grandchild', 'child')],
				{ groupingFields },
			),
		);
		expect(model.rows.filter((row) => row.type !== 'chat')).toHaveLength(4);
		expect(model.rows.filter((row) => row.type === 'chat').map((row) => row.depth)).toEqual([
			4, 5, 6,
		]);
		expect(model.rows.find((row) => row.key === 'chat:child')).toMatchObject({
			executorGrouped: true,
			section: 'inactive',
			reorderScopeKey: JSON.stringify([
				true,
				false,
				'parent',
				'normal',
				[
					['executor', 'local'],
					['project', sidebarProjectKey('/workspace/app', 'local')],
					['activity', 'inactive'],
					['status', 'caught-up'],
				],
			]),
			reorderScopeIds: ['child'],
		});
	});

	it.each([
		{ match: undefined, headers: ['ready-for-review', 'caught-up'], depth: 6 },
		{ match: 'same', headers: [], depth: 5 },
		{ match: 'different', headers: ['ready-for-review'], depth: 6 },
	])(
		'compares listed siblings with their parent when searching for $match',
		({ match, headers, depth }) => {
			const model = buildSidebarRowModel(
				projectionInput(
					[
						chat('parent'),
						delegated('same', 'parent'),
						delegated('different', 'parent', { isUnread: true }),
					],
					{ groupingFields, matchingChatIds: match ? new Set([match]) : undefined },
				),
			);
			const parentIndex = model.rows.findIndex((row) => row.key === 'chat:parent');
			const children = model.rows.slice(parentIndex + 1);
			expect(
				children.filter((row) => row.type === 'section-header').map((row) => row.section),
			).toEqual(headers);
			expect(children.at(-1)?.depth).toBe(depth);
		},
	);

	it('omits all four inherited fields when a different branch is hidden', () => {
		const working = { isProcessing: true, lastActivityAt: '2026-02-01T11:00:00Z' };
		const input = projectionInput(
			[
				chat('parent', working),
				delegated('same', 'parent', working),
				delegated('different', 'parent', { executorId: 'remote', projectPath: '/other' }),
			],
			{ groupingFields, hideIdleDelegatedChats: true },
		);
		const listed = buildSidebarRowModel(input);
		expect(listed.rows.slice(4)).toMatchObject([
			{ key: 'chat:parent', depth: 4 },
			{ key: 'chat:same', depth: 5, executorGrouped: true, section: 'active' },
		]);
		const search = buildSidebarRowModel({ ...input, matchingChatIds: new Set(['different']) });
		expect(search.rows.slice(5)).toMatchObject([
			{ type: 'executor-header', executorId: 'remote' },
			{ type: 'project-header', projectPath: '/other' },
			{ type: 'section-header', section: 'inactive' },
			{ type: 'section-header', section: 'caught-up' },
			{ key: 'chat:different', depth: 9 },
		]);
	});

	it.each(['inactive', 'archived'] as const)(
		'ignores a hidden %s delegate and restores grouping when it is selected',
		(section) => {
			const recent = { lastActivityAt: '2026-02-01T11:00:00Z' };
			const input = projectionInput(
				[
					chat('parent', recent),
					delegated('working', 'parent', { ...recent, isProcessing: true }),
					delegated('idle', 'parent', { isArchived: section === 'archived' }),
				],
				{
					groupingFields: [{ field: 'activity', enabled: true }],
					hideIdleDelegatedChats: true,
					separateArchivedBranches: false,
				},
			);
			const listed = buildSidebarRowModel(input);
			expect(listed.rows).toMatchObject([
				{ section: 'active', count: 2 },
				{ key: 'chat:parent', depth: 1 },
				{ key: 'chat:working', depth: 2, section: 'active' },
			]);
			const selected = buildSidebarRowModel({ ...input, selectedChatId: 'idle' });
			expect(selected.rows.slice(2)).toMatchObject([
				{ type: 'section-header', section: 'active' },
				{ key: 'chat:working', depth: 3 },
				{ type: 'section-header', section },
				{ key: 'chat:idle', depth: 3 },
			]);
			const working = listed.rows[2];
			if (working.type !== 'chat') throw new Error('Expected the working delegate');
			expect(selected.rows[3]).toMatchObject({ reorderScopeKey: working.reorderScopeKey });
			const collapsedProjectKeys = new Set([selected.rows[2].key]);
			expect(
				buildSidebarRowModel({ ...input, selectedChatId: 'idle', collapsedProjectKeys })
					.visibleChatIds,
			).toEqual(['parent', 'idle']);
			expect(buildSidebarRowModel({ ...input, collapsedProjectKeys }).visibleChatIds).toEqual([
				'parent',
				'working',
			]);
		},
	);

	it('does not omit a unanimous child value that differs from its parent', () => {
		const model = buildSidebarRowModel(
			projectionInput(
				[
					chat('parent'),
					delegated('a', 'parent', { isUnread: true }),
					delegated('b', 'parent', { isUnread: true }),
				],
				{ groupingFields },
			),
		);
		expect(
			model.rows.filter((row) => row.type === 'section-header').map((row) => row.section),
		).toEqual(['inactive', 'caught-up', 'ready-for-review']);
		expect(model.rows.find((row) => row.key === 'chat:a')).toMatchObject({
			depth: 6,
			reorderScopeIds: ['a', 'b'],
		});
	});

	it.each([
		['/repo/', false, 'local', 1],
		['/repo/app', true, 'local', 1],
		['/repo/app', false, 'local', 2],
		['/repo/', true, 'remote', 2],
	] as const)(
		'compares effective project identities: %s, combine=%s, executor=%s',
		(path, combine, executor, count) => {
			const model = buildSidebarRowModel(
				projectionInput(
					[
						chat('parent', { projectPath: '/repo' }),
						delegated('child', 'parent', { projectPath: path, executorId: executor }),
					],
					{
						groupingFields: [{ field: 'project', enabled: true }],
						groupNestedProjectPaths: combine,
					},
				),
			);
			expect(model.rows.filter((row) => row.type === 'project-header')).toHaveLength(count);
		},
	);

	it('ignores collapse on an omitted header but preserves collapse on a visible later field', () => {
		const path = [['executor', 'local']] as const;
		const input = projectionInput(
			[chat('parent'), delegated('child', 'parent', { projectPath: '/other' })],
			{
				groupingFields: [
					{ field: 'executor', enabled: true },
					{ field: 'project', enabled: true },
				],
				collapsedProjectKeys: new Set([sidebarGroupCollapseKey('parent', path)]),
			},
		);
		const expanded = buildSidebarRowModel(input);
		expect(expanded.visibleChatIds).toEqual(['parent', 'child']);
		const key = sidebarGroupCollapseKey('parent', [
			...path,
			['project', sidebarProjectKey('/other', 'local')],
		]);
		expect(expanded.rows.find((row) => row.key === key)).toMatchObject({
			depth: 3,
			executorGrouped: true,
		});
		expect(
			buildSidebarRowModel({ ...input, collapsedProjectKeys: new Set([key]) }).visibleChatIds,
		).toEqual(['parent']);
	});

	it('preserves every visible group inset beyond depth six', () => {
		const model = buildSidebarRowModel(
			projectionInput(
				[
					chat('parent'),
					delegated('child', 'parent', {
						executorId: 'remote',
						projectPath: '/other',
						isUnread: true,
						lastActivityAt: '2026-02-01T11:00:00Z',
					}),
				],
				{ groupingFields },
			),
		);
		const rows = model.rows.filter((row) => row.type === 'chat');
		expect(rows.map((row) => row.depth)).toEqual([4, 9]);
		expect(rows.map((row) => sidebarChatInset(row, 'single-line'))).toEqual([48, 108]);
		for (let depth = 6; depth <= 10; depth++) {
			expect(sidebarHeaderInset(depth)).toBe(12 + depth * 12);
			expect(sidebarChatInset({ ...rows[0], depth: depth + 1 }, 'single-line')).toBe(
				sidebarHeaderInset(depth),
			);
		}
	});
});
