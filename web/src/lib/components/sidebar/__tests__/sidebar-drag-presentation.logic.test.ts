import { describe, expect, it } from 'vitest';
import type {
	SidebarVirtualChatRow,
	SidebarVirtualRow,
	SidebarVirtualSectionHeaderRow,
	SidebarTreeGuide,
} from '$lib/sidebar/display/sidebar-virtual-chat-list';
import { chat } from '$lib/sidebar/display/__tests__/sidebar-fixtures';
import { captureDragPresentation, dragPresentationMatches } from '../sidebar-drag-presentation';

function chatRow(
	id: string,
	overrides: Partial<SidebarVirtualChatRow> = {},
): SidebarVirtualChatRow {
	return {
		type: 'chat',
		key: `chat:${id}`,
		depth: 0,
		chat: chat(id),
		list: 'normal',
		isPinned: false,
		isArchived: false,
		reorderScopeKey: 'normal:root',
		reorderScopeIds: [],
		...overrides,
	};
}

function sectionHeaderRow(
	overrides: Partial<SidebarVirtualSectionHeaderRow> = {},
): SidebarVirtualSectionHeaderRow {
	return {
		type: 'section-header',
		key: 'section:active',
		depth: 0,
		section: 'active',
		count: 2,
		containsChat: () => false,
		isCollapsed: false,
		...overrides,
	};
}

function countingScope(values: readonly string[]): { scope: string[]; reads: () => number } {
	let reads = 0;
	const scope = new Proxy([...values], {
		get(target, property, receiver) {
			if (typeof property === 'string' && /^\d+$/.test(property)) reads += 1;
			return Reflect.get(target, property, receiver);
		},
	});
	return { scope, reads: () => reads };
}

describe('sidebar drag presentation', () => {
	it('matches equivalent rows with fresh shared scope arrays', () => {
		const rows = [
			chatRow('0', { reorderScopeIds: ['chat-0', 'chat-1'] }),
			chatRow('1', { reorderScopeIds: ['chat-0', 'chat-1'] }),
		];
		const snapshot = captureDragPresentation(rows);
		const freshScope = ['chat-0', 'chat-1'];
		expect(
			dragPresentationMatches(snapshot, [
				chatRow('0', { reorderScopeIds: freshScope }),
				chatRow('1', { reorderScopeIds: freshScope }),
			]),
		).toBe(true);
		expect(
			dragPresentationMatches(snapshot, [
				chatRow('0', { reorderScopeIds: ['chat-0', 'chat-1'] }),
				chatRow('1', { reorderScopeIds: ['chat-0', 'chat-1'] }),
			]),
		).toBe(true);
		expect(
			dragPresentationMatches(snapshot, [
				chatRow('0', { reorderScopeIds: ['chat-0', 'chat-2'] }),
				chatRow('1', { reorderScopeIds: freshScope }),
			]),
		).toBe(false);
	});

	it('compares scope and key values without delimiter collisions', () => {
		const rows = [
			chatRow('0', {
				key: 'a|b:c',
				reorderScopeKey: 'scope|x:y',
				reorderScopeIds: ['a,b'],
			}),
		];
		const snapshot = captureDragPresentation(rows);
		expect(
			dragPresentationMatches(snapshot, [
				chatRow('0', {
					key: 'a|b:c',
					reorderScopeKey: 'scope|x:y',
					reorderScopeIds: ['a,b'],
				}),
			]),
		).toBe(true);
		expect(
			dragPresentationMatches(snapshot, [
				chatRow('0', {
					key: 'a|b:c',
					reorderScopeKey: 'scope|x:y',
					reorderScopeIds: ['a', 'b'],
				}),
			]),
		).toBe(false);
		expect(
			dragPresentationMatches(snapshot, [
				chatRow('0', {
					key: 'a',
					reorderScopeKey: 'b:c',
					reorderScopeIds: ['a,b'],
				}),
			]),
		).toBe(false);
	});

	it('detects structural row changes', () => {
		const tree: SidebarTreeGuide = {
			parentDepth: 0,
			delegationDepth: 1,
			continuations: null,
			isLastChild: false,
		};
		const header = sectionHeaderRow({ tree, isCollapsed: false });
		const chatZero = chatRow('0', {
			depth: 1,
			tree,
			reorderScopeIds: ['0'],
			contextOnly: false,
		});
		const chatOne = chatRow('1', {
			depth: 1,
			tree,
			reorderScopeIds: ['0', '1'],
			contextOnly: true,
		});
		const baseRows: SidebarVirtualRow[] = [header, chatZero, chatOne];
		const snapshot = captureDragPresentation(baseRows);
		expect(dragPresentationMatches(snapshot, [header, chatZero, chatOne])).toBe(true);
		const mutations: SidebarVirtualRow[][] = [
			[chatZero, chatOne],
			[chatZero, header, chatOne],
			[sectionHeaderRow({ key: 'section:inactive', tree }), chatZero, chatOne],
			[sectionHeaderRow({ depth: 1, tree }), chatZero, chatOne],
			[sectionHeaderRow({ tree, isCollapsed: true }), chatZero, chatOne],
			[sectionHeaderRow({ tree: { ...tree, isLastChild: true } }), chatZero, chatOne],
			[sectionHeaderRow({ tree: { ...tree, parentDepth: 1 } }), chatZero, chatOne],
			[sectionHeaderRow({ tree: { ...tree, delegationDepth: 2 } }), chatZero, chatOne],
			[sectionHeaderRow({ tree: undefined }), chatZero, chatOne],
			[header, { ...chatZero, tree: undefined }, chatOne],
			[header, { ...chatZero, key: 'chat:other' }, chatOne],
			[header, { ...chatZero, depth: 0 }, chatOne],
			[header, { ...chatZero, list: 'pinned' }, chatOne],
			[header, { ...chatZero, reorderScopeKey: 'other' }, chatOne],
			[header, { ...chatZero, reorderScopeIds: ['2'] }, chatOne],
			[header, { ...chatZero, contextOnly: true }, chatOne],
			[header, chatZero, { ...chatOne, contextOnly: false }],
			[header, chatZero, { ...chatOne, reorderScopeIds: ['0', '2'] }],
			[header, chatZero, { ...chatOne, reorderScopeIds: ['1', '0'] }],
		];
		for (const rows of mutations) {
			expect(dragPresentationMatches(snapshot, rows)).toBe(false);
		}
	});

	it('validates thousands of roots sharing one scope in linear work', () => {
		const count = 2200;
		const ids = Array.from({ length: count }, (_, index) => `chat-root-${index}`);
		const sharedChat = chat('root');
		const snapshotScope = countingScope(ids);
		const snapshotRows: SidebarVirtualRow[] = ids.map((id, index) =>
			chatRow(id, {
				depth: index,
				chat: sharedChat,
				reorderScopeIds: snapshotScope.scope,
			}),
		);
		const snapshot = captureDragPresentation(snapshotRows);
		expect(snapshot.scopes).toHaveLength(1);
		expect(snapshotScope.reads()).toBe(0);

		const currentScope = countingScope(ids);
		const currentRows: SidebarVirtualRow[] = ids.map((id, index) =>
			chatRow(id, {
				depth: index,
				chat: sharedChat,
				reorderScopeIds: currentScope.scope,
			}),
		);
		expect(dragPresentationMatches(snapshot, currentRows)).toBe(true);
		expect(currentScope.reads()).toBeLessThanOrEqual(ids.length + 1);
		expect(snapshotScope.reads()).toBeLessThanOrEqual(ids.length + 1);

		const changedRows = currentRows.map((row, index) =>
			index === count - 1
				? chatRow(ids[index], {
						depth: index,
						chat: sharedChat,
						reorderScopeIds: currentScope.scope,
						list: 'pinned',
					})
				: row,
		);
		expect(dragPresentationMatches(snapshot, changedRows)).toBe(false);
	});
});
