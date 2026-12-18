import type { PersistedChatOrderGroup } from '$shared/chat-order-contracts';
import type { SidebarVirtualRow } from '$lib/sidebar/display/sidebar-virtual-chat-list';

interface DragTreeSignature {
	readonly parentDepth: number;
	readonly delegationDepth: number;
	readonly isLastChild: boolean;
}

interface DragChatRowSignature {
	readonly type: 'chat';
	readonly key: string;
	readonly depth: number;
	readonly tree: DragTreeSignature | null;
	readonly list: PersistedChatOrderGroup;
	readonly reorderScopeKey: string;
	readonly scopeIndex: number;
	readonly contextOnly: boolean;
}

interface DragOtherRowSignature {
	readonly type: Exclude<SidebarVirtualRow['type'], 'chat'>;
	readonly key: string;
	readonly depth: number;
	readonly tree: DragTreeSignature | null;
	readonly isCollapsed: boolean;
}

type DragRowSignature = DragChatRowSignature | DragOtherRowSignature;

export interface DragPresentationSnapshot {
	readonly rows: readonly DragRowSignature[];
	readonly scopes: readonly (readonly string[])[];
}

function treeSignature(row: SidebarVirtualRow): DragTreeSignature | null {
	const tree = row.tree;
	return tree
		? {
				parentDepth: tree.parentDepth,
				delegationDepth: tree.delegationDepth,
				isLastChild: tree.isLastChild,
			}
		: null;
}

function treeMatches(row: SidebarVirtualRow, expected: DragTreeSignature | null): boolean {
	const tree = row.tree;
	if (!expected) return tree === undefined;
	return (
		tree !== undefined &&
		tree.parentDepth === expected.parentDepth &&
		tree.delegationDepth === expected.delegationDepth &&
		tree.isLastChild === expected.isLastChild
	);
}

function scopeMatches(
	expected: readonly string[],
	current: readonly string[],
	expectedScopeIndex: number,
	verified: Map<readonly string[], Set<number>>,
): boolean {
	if (expected === current) return true;
	let indexes = verified.get(current);
	if (indexes?.has(expectedScopeIndex)) return true;
	if (expected.length !== current.length) return false;
	for (let index = 0; index < expected.length; index += 1) {
		if (expected[index] !== current[index]) return false;
	}
	if (!indexes) {
		indexes = new Set<number>();
		verified.set(current, indexes);
	}
	indexes.add(expectedScopeIndex);
	return true;
}

export function captureDragPresentation(
	rows: readonly SidebarVirtualRow[],
): DragPresentationSnapshot {
	const scopeIndexes = new Map<readonly string[], number>();
	const scopes: (readonly string[])[] = [];
	const signatures: DragRowSignature[] = [];
	for (const row of rows) {
		const tree = treeSignature(row);
		if (row.type === 'chat') {
			let scopeIndex = scopeIndexes.get(row.reorderScopeIds);
			if (scopeIndex === undefined) {
				scopeIndex = scopes.length;
				scopeIndexes.set(row.reorderScopeIds, scopeIndex);
				scopes.push(row.reorderScopeIds);
			}
			signatures.push({
				type: 'chat',
				key: row.key,
				depth: row.depth,
				tree,
				list: row.list,
				reorderScopeKey: row.reorderScopeKey,
				scopeIndex,
				contextOnly: row.contextOnly === true,
			});
		} else {
			signatures.push({
				type: row.type,
				key: row.key,
				depth: row.depth,
				tree,
				isCollapsed: row.isCollapsed,
			});
		}
	}
	return { rows: signatures, scopes };
}

export function dragPresentationMatches(
	snapshot: DragPresentationSnapshot,
	rows: readonly SidebarVirtualRow[],
): boolean {
	if (rows.length !== snapshot.rows.length) return false;
	const verified = new Map<readonly string[], Set<number>>();
	for (let index = 0; index < rows.length; index += 1) {
		const row = rows[index];
		const expected = snapshot.rows[index];
		if (row.type !== expected.type || row.key !== expected.key || row.depth !== expected.depth)
			return false;
		if (!treeMatches(row, expected.tree)) return false;
		if (expected.type === 'chat') {
			if (row.type !== 'chat') return false;
			if (
				row.list !== expected.list ||
				row.reorderScopeKey !== expected.reorderScopeKey ||
				(row.contextOnly === true) !== expected.contextOnly
			)
				return false;
			if (
				!scopeMatches(
					snapshot.scopes[expected.scopeIndex],
					row.reorderScopeIds,
					expected.scopeIndex,
					verified,
				)
			)
				return false;
		} else {
			if (row.type === 'chat') return false;
			if (row.isCollapsed !== expected.isCollapsed) return false;
		}
	}
	return true;
}
