import { WORKSPACE_WINDOW_RESOURCE_CEILING } from '../surface-types';
import { describe, expect, it } from 'vitest';
import {
	CANONICAL_CHAT_SURFACE_ID,
	CANONICAL_WINDOW_ID,
	canonicalWorkspaceSnapshot,
} from '../canonical-layout';
import {
	parsePersistedWorkspaceLayout,
	serializeWorkspaceLayout,
	WORKSPACE_LAYOUT_MAX_PARSE_DEPTH,
	WORKSPACE_LAYOUT_MAX_PARSE_NODES,
	WORKSPACE_LAYOUT_MAX_TAB_REFS,
	WORKSPACE_LAYOUT_MAX_UNPLACED_TERMINALS,
} from '../layout-schema';
import {
	portableSingletonDescriptor,
	workflowEditorSurface,
	workflowRunSurface,
	type WorkspaceLayoutSnapshot,
} from '../surface-types';
import { reduceWorkspaceLayout } from '../workspace-layout.svelte';
import { collectWindowNodes, windowNodeById } from '../window-tree';
import type {
	PersistedWorkspaceLayoutNode,
	PersistedWorkspaceSurfaceRef,
} from '$shared/workspace-layout';

function persistedWindow(index: number): PersistedWorkspaceLayoutNode {
	return {
		type: 'window',
		id: `window-budget-${index}`,
		order: [{ type: 'chat', chatId: `chat-budget-${index}` }],
		active: { type: 'chat', chatId: `chat-budget-${index}` },
		mru: [],
	};
}

function skewedTree(depth: number): PersistedWorkspaceLayoutNode {
	let root = persistedWindow(1);
	for (let level = 2; level <= depth; level += 1) {
		root = {
			type: 'partition',
			id: `partition-depth-${level}`,
			direction: 'horizontal',
			ratio: 0.5,
			children: [persistedWindow(level), root],
		};
	}
	return root;
}

function fullTreeWithNodes(nodeCount: number): PersistedWorkspaceLayoutNode {
	const leafCount = (nodeCount + 1) / 2;
	return balancedTree(Array.from({ length: leafCount }, (_, index) => persistedWindow(index + 1)));
}

function balancedTree(
	windows: readonly PersistedWorkspaceLayoutNode[],
): PersistedWorkspaceLayoutNode {
	let level = [...windows];
	let partitionIndex = 0;
	while (level.length > 1) {
		const next: PersistedWorkspaceLayoutNode[] = [];
		for (let index = 0; index < level.length; index += 2) {
			const first = level[index]!;
			const second = level[index + 1];
			if (!second) {
				next.push(first);
				continue;
			}
			partitionIndex += 1;
			next.push({
				type: 'partition',
				id: `partition-node-${partitionIndex}`,
				direction: 'horizontal',
				ratio: 0.5,
				children: [first, second],
			});
		}
		level = next;
	}
	return level[0]!;
}

describe('workspace layout V2 schema', () => {
	it('keeps the window ceiling within the worst-case restore budgets', () => {
		expect(WORKSPACE_WINDOW_RESOURCE_CEILING).toBeLessThanOrEqual(WORKSPACE_LAYOUT_MAX_PARSE_DEPTH);
		expect(2 * WORKSPACE_WINDOW_RESOURCE_CEILING - 1).toBeLessThanOrEqual(
			WORKSPACE_LAYOUT_MAX_PARSE_NODES,
		);
	});

	it.each([12, 16, WORKSPACE_WINDOW_RESOURCE_CEILING])(
		'round-trips %d runtime-created windows in a maximally skewed tree',
		(count) => {
			let snapshot = reduceWorkspaceLayout(canonicalWorkspaceSnapshot(), [
				{ type: 'close-window', windowId: 'window-files' },
				{ type: 'set-window-chat', windowId: CANONICAL_WINDOW_ID, chatId: 'chat-1' },
			]);
			for (let index = 2; index <= count; index++) {
				snapshot = reduceWorkspaceLayout(snapshot, [
					{
						type: 'open-chat-in-new-window',
						chatId: `chat-${index}`,
						targetWindowId: CANONICAL_WINDOW_ID,
						edge: 'right',
						newWindowId: `window-${index}`,
						partitionId: `partition-${index}`,
					},
				]);
			}
			const persisted = serializeWorkspaceLayout(snapshot);
			const restored = parsePersistedWorkspaceLayout(JSON.stringify(persisted));

			expect(restored.source).toBe('valid');
			expect(collectWindowNodes(restored.snapshot.desktopRoot)).toHaveLength(count);
			expect(serializeWorkspaceLayout(restored.snapshot)).toEqual(persisted);
			expect(restored.snapshot.surfaces).toEqual(snapshot.surfaces);
		},
	);

	it('round-trips mixed window topology, local tab MRU, ratios, terminals, and Chat IDs', () => {
		const snapshot = reduceWorkspaceLayout(canonicalWorkspaceSnapshot(), [
			{ type: 'set-window-chat', windowId: CANONICAL_WINDOW_ID, chatId: 'chat-a' },
			{
				type: 'register-surface',
				surface: portableSingletonDescriptor('git'),
				windowId: CANONICAL_WINDOW_ID,
			},
			{
				type: 'open-chat-in-new-window',
				chatId: 'chat-b',
				targetWindowId: CANONICAL_WINDOW_ID,
				edge: 'right',
				newWindowId: 'window-two',
				partitionId: 'partition-root',
			},
			{
				type: 'register-surface-in-new-window',
				surface: { id: 'terminal:t1', type: 'terminal', terminalId: 't1' },
				targetWindowId: 'window-two',
				edge: 'bottom',
				newWindowId: 'window-three',
				partitionId: 'partition-nested',
			},
			{ type: 'set-partition-ratio', partitionId: 'partition-root', ratio: 0.62 },
		]);
		const persisted = serializeWorkspaceLayout({
			...snapshot,
			fullscreenWindowId: 'window-two',
			unplacedTerminalIds: ['spare'],
		});
		const result = parsePersistedWorkspaceLayout(JSON.stringify(persisted));

		expect(result.source).toBe('valid');
		expect(serializeWorkspaceLayout(result.snapshot)).toEqual(persisted);
		expect(result.snapshot.surfaces[CANONICAL_CHAT_SURFACE_ID]).toMatchObject({ chatId: 'chat-a' });
		expect(result.snapshot.surfaces['chat-view:window-two']).toMatchObject({ chatId: 'chat-b' });
		expect(result.snapshot.unplacedTerminalIds).toEqual(['spare']);
		expect(result.snapshot.fullscreenWindowId).toBeNull();
	});

	it('restores a null Chat ID and keeps only the first Chat ref in a window', () => {
		const result = parsePersistedWorkspaceLayout(
			JSON.stringify({
				version: 2,
				root: {
					type: 'window',
					id: 'window-main',
					order: [
						{ type: 'chat', chatId: null },
						{ type: 'chat', chatId: 'ignored' },
						{ type: 'singleton', kind: 'git' },
					],
					active: { type: 'chat', chatId: 'ignored-active-value' },
					mru: [
						{ type: 'singleton', kind: 'git' },
						{ type: 'chat', chatId: 'ignored-mru-value' },
					],
				},
				unplacedTerminalIds: [],
			}),
		);

		expect(result.source).toBe('valid');
		expect(result.snapshot.surfaces[CANONICAL_CHAT_SURFACE_ID]).toEqual({
			id: CANONICAL_CHAT_SURFACE_ID,
			type: 'chat',
			chatId: null,
		});
		expect(windowNodeById(result.snapshot.desktopRoot, CANONICAL_WINDOW_ID)?.tabs).toEqual({
			order: [CANONICAL_CHAT_SURFACE_ID, 'singleton:git'],
			activeId: CANONICAL_CHAT_SURFACE_ID,
			mru: [CANONICAL_CHAT_SURFACE_ID, 'singleton:git'],
		});
	});

	it('preserves multiple unassigned Chat views', () => {
		const persisted = {
			version: 2 as const,
			root: {
				type: 'partition' as const,
				id: 'partition-root',
				direction: 'horizontal' as const,
				ratio: 0.5,
				children: [
					{
						type: 'window' as const,
						id: 'window-a',
						order: [{ type: 'chat' as const, chatId: null }],
						active: { type: 'chat' as const, chatId: null },
						mru: [{ type: 'chat' as const, chatId: null }],
					},
					{
						type: 'window' as const,
						id: 'window-b',
						order: [{ type: 'chat' as const, chatId: null }],
						active: { type: 'chat' as const, chatId: null },
						mru: [{ type: 'chat' as const, chatId: null }],
					},
				],
			},
			unplacedTerminalIds: [],
		};

		const result = parsePersistedWorkspaceLayout(JSON.stringify(persisted));

		expect(result.source).toBe('valid');
		expect(result.snapshot.surfaces['chat-view:window-a']).toMatchObject({ chatId: null });
		expect(result.snapshot.surfaces['chat-view:window-b']).toMatchObject({ chatId: null });
		expect(serializeWorkspaceLayout(result.snapshot)).toEqual(persisted);
	});

	it('deduplicates global surfaces and keeps the first active duplicate Chat assignment', () => {
		const result = parsePersistedWorkspaceLayout(
			JSON.stringify({
				version: 2,
				root: {
					type: 'partition',
					id: 'partition-root',
					direction: 'horizontal',
					ratio: 0.5,
					children: [
						{
							type: 'window',
							id: 'window-a',
							order: [
								{ type: 'chat', chatId: 'same' },
								{ type: 'singleton', kind: 'git' },
								{ type: 'terminal', terminalId: 't1' },
							],
							active: { type: 'chat', chatId: 'same' },
							mru: [],
						},
						{
							type: 'window',
							id: 'window-b',
							order: [
								{ type: 'chat', chatId: 'same' },
								{ type: 'singleton', kind: 'git' },
								{ type: 'terminal', terminalId: 't1' },
								{ type: 'singleton', kind: 'files' },
							],
							active: { type: 'chat', chatId: 'same' },
							mru: [],
						},
					],
				},
				unplacedTerminalIds: ['t1', 't2', 't2'],
			}),
		);

		expect(result.source).toBe('valid');
		expect(windowNodeById(result.snapshot.desktopRoot, 'window-a')?.tabs.order).toEqual([
			'chat-view:window-a',
			'singleton:git',
			'terminal:t1',
		]);
		expect(windowNodeById(result.snapshot.desktopRoot, 'window-b')?.tabs.order).toEqual([
			'chat-view:window-b',
			'singleton:files',
		]);
		expect(result.snapshot.surfaces['chat-view:window-a']).toMatchObject({ chatId: 'same' });
		expect(result.snapshot.surfaces['chat-view:window-b']).toMatchObject({ chatId: null });
		expect(result.snapshot.unplacedTerminalIds).toEqual(['t2']);
		const repaired = serializeWorkspaceLayout(result.snapshot);
		const reparsed = parsePersistedWorkspaceLayout(JSON.stringify(repaired));
		expect(reparsed.source).toBe('valid');
		expect(serializeWorkspaceLayout(reparsed.snapshot)).toEqual(repaired);
	});

	it('prefers a later active duplicate Chat assignment without changing window tab state', () => {
		const result = parsePersistedWorkspaceLayout(
			JSON.stringify({
				version: 2,
				root: {
					type: 'partition',
					id: 'partition-root',
					direction: 'horizontal',
					ratio: 0.4,
					children: [
						{
							type: 'window',
							id: 'window-a',
							order: [
								{ type: 'chat', chatId: 'same' },
								{ type: 'singleton', kind: 'git' },
							],
							active: { type: 'singleton', kind: 'git' },
							mru: [
								{ type: 'singleton', kind: 'git' },
								{ type: 'chat', chatId: 'same' },
							],
						},
						{
							type: 'window',
							id: 'window-b',
							order: [
								{ type: 'chat', chatId: 'same' },
								{ type: 'singleton', kind: 'files' },
							],
							active: { type: 'chat', chatId: 'same' },
							mru: [
								{ type: 'chat', chatId: 'same' },
								{ type: 'singleton', kind: 'files' },
							],
						},
					],
				},
				unplacedTerminalIds: [],
			}),
		);

		expect(result.source).toBe('valid');
		expect(result.snapshot.surfaces['chat-view:window-a']).toMatchObject({ chatId: null });
		expect(result.snapshot.surfaces['chat-view:window-b']).toMatchObject({ chatId: 'same' });
		expect(windowNodeById(result.snapshot.desktopRoot, 'window-a')?.tabs).toEqual({
			order: ['chat-view:window-a', 'singleton:git'],
			activeId: 'singleton:git',
			mru: ['singleton:git', 'chat-view:window-a'],
		});
		expect(windowNodeById(result.snapshot.desktopRoot, 'window-b')?.tabs).toEqual({
			order: ['chat-view:window-b', 'singleton:files'],
			activeId: 'chat-view:window-b',
			mru: ['chat-view:window-b', 'singleton:files'],
		});
	});

	it('keeps the first depth-first duplicate when neither Chat tab is active', () => {
		const result = parsePersistedWorkspaceLayout(
			JSON.stringify({
				version: 2,
				root: {
					type: 'partition',
					id: 'partition-root',
					direction: 'horizontal',
					ratio: 0.5,
					children: [
						{
							type: 'window',
							id: 'window-a',
							order: [
								{ type: 'chat', chatId: 'same' },
								{ type: 'singleton', kind: 'git' },
							],
							active: { type: 'singleton', kind: 'git' },
							mru: [],
						},
						{
							type: 'window',
							id: 'window-b',
							order: [
								{ type: 'chat', chatId: 'same' },
								{ type: 'singleton', kind: 'files' },
							],
							active: { type: 'singleton', kind: 'files' },
							mru: [],
						},
					],
				},
				unplacedTerminalIds: [],
			}),
		);

		expect(result.source).toBe('valid');
		expect(result.snapshot.surfaces['chat-view:window-a']).toMatchObject({ chatId: 'same' });
		expect(result.snapshot.surfaces['chat-view:window-b']).toMatchObject({ chatId: null });
	});

	it('round-trips and globally deduplicates global chat singletons', () => {
		const result = parsePersistedWorkspaceLayout(
			JSON.stringify({
				version: 2,
				root: {
					type: 'partition',
					id: 'partition-root',
					direction: 'horizontal',
					ratio: 0.5,
					children: [
						{
							type: 'window',
							id: 'window-a',
							order: [
								{ type: 'chat', chatId: 'chat-a' },
								{ type: 'singleton', kind: 'chat-map' },
								{ type: 'singleton', kind: 'chat-canvas' },
								{ type: 'singleton', kind: 'chat-board' },
							],
							active: { type: 'singleton', kind: 'chat-map' },
							mru: [],
						},
						{
							type: 'window',
							id: 'window-b',
							order: [
								{ type: 'chat', chatId: 'chat-b' },
								{ type: 'singleton', kind: 'chat-map' },
								{ type: 'singleton', kind: 'chat-canvas' },
								{ type: 'singleton', kind: 'chat-board' },
							],
							active: { type: 'chat', chatId: 'chat-b' },
							mru: [],
						},
					],
				},
				unplacedTerminalIds: [],
			}),
		);

		expect(result.source).toBe('valid');
		expect(windowNodeById(result.snapshot.desktopRoot, 'window-a')?.tabs.order).toContain(
			'singleton:chat-map',
		);
		expect(windowNodeById(result.snapshot.desktopRoot, 'window-b')?.tabs.order).not.toContain(
			'singleton:chat-map',
		);
		expect(windowNodeById(result.snapshot.desktopRoot, 'window-a')?.tabs.order).toContain(
			'singleton:chat-canvas',
		);
		expect(windowNodeById(result.snapshot.desktopRoot, 'window-b')?.tabs.order).not.toContain(
			'singleton:chat-canvas',
		);
		expect(windowNodeById(result.snapshot.desktopRoot, 'window-a')?.tabs.order).toContain(
			'singleton:chat-board',
		);
		expect(windowNodeById(result.snapshot.desktopRoot, 'window-b')?.tabs.order).not.toContain(
			'singleton:chat-board',
		);
		expect(serializeWorkspaceLayout(result.snapshot).root).toMatchObject({
			type: 'partition',
		});
		expect(JSON.stringify(serializeWorkspaceLayout(result.snapshot))).toContain('chat-map');
		expect(JSON.stringify(serializeWorkspaceLayout(result.snapshot))).toContain('chat-canvas');
		expect(JSON.stringify(serializeWorkspaceLayout(result.snapshot))).toContain('chat-board');
	});

	it('repairs invalid active and MRU refs, clamps ratios, and collapses empty branches', () => {
		const result = parsePersistedWorkspaceLayout(
			JSON.stringify({
				version: 2,
				root: {
					type: 'partition',
					id: 'partition-root',
					direction: 'horizontal',
					ratio: 9,
					children: [
						{
							type: 'window',
							id: 'window-main',
							order: [
								{ type: 'chat', chatId: 'a' },
								{ type: 'singleton', kind: 'git' },
							],
							active: { type: 'terminal', terminalId: 'missing' },
							mru: [
								{ type: 'singleton', kind: 'git' },
								{ type: 'singleton', kind: 'git' },
								{ type: 'terminal', terminalId: 'missing' },
							],
						},
						{
							type: 'window',
							id: 'window-empty',
							order: [{ type: 'unknown' }],
							active: null,
							mru: [],
						},
					],
				},
				unplacedTerminalIds: [],
			}),
		);

		expect(result.source).toBe('valid');
		expect(result.snapshot.desktopRoot.type).toBe('window');
		const root = result.snapshot.desktopRoot;
		if (root.type !== 'window') throw new Error('Expected collapsed window');
		expect(root.tabs.activeId).toBe('chat-view:window-main');
		expect(root.tabs.mru).toEqual(['chat-view:window-main', 'singleton:git']);
	});

	it('caps malformed oversized topology before repairing duplicate Chat assignments', () => {
		const windows: PersistedWorkspaceLayoutNode[] = [
			{
				type: 'window',
				id: 'window-1',
				order: [{ type: 'singleton', kind: 'git' }],
				active: { type: 'singleton', kind: 'git' },
				mru: [],
			},
			{
				type: 'window',
				id: 'window-2',
				order: [
					{ type: 'chat', chatId: 'chat-retained' },
					{ type: 'singleton', kind: 'files' },
				],
				active: { type: 'singleton', kind: 'files' },
				mru: [],
			},
			...Array.from({ length: WORKSPACE_WINDOW_RESOURCE_CEILING - 2 }, (_, index) => ({
				type: 'window' as const,
				id: `window-${index + 3}`,
				order: [{ type: 'chat' as const, chatId: `chat-${index + 3}` }],
				active: { type: 'chat' as const, chatId: `chat-${index + 3}` },
				mru: [],
			})),
			{
				type: 'window',
				id: 'window-overflow',
				order: [
					{ type: 'chat', chatId: 'chat-retained' },
					{ type: 'terminal', terminalId: 'terminal-overflow' },
				],
				active: { type: 'chat', chatId: 'chat-retained' },
				mru: [{ type: 'terminal', terminalId: 'terminal-overflow' }],
			},
		];
		const root = balancedTree(windows);
		const result = parsePersistedWorkspaceLayout(
			JSON.stringify({ version: 2, root, unplacedTerminalIds: [] }),
		);
		expect(result.source).toBe('valid');
		expect(collectWindowNodes(result.snapshot.desktopRoot)).toHaveLength(
			WORKSPACE_WINDOW_RESOURCE_CEILING,
		);
		expect(windowNodeById(result.snapshot.desktopRoot, 'window-1')?.tabs.order).toEqual([
			'singleton:git',
			'terminal:terminal-overflow',
		]);
		expect(
			Object.values(result.snapshot.surfaces).filter((surface) => surface.type === 'chat'),
		).toHaveLength(WORKSPACE_WINDOW_RESOURCE_CEILING - 1);
		expect(result.snapshot.surfaces['chat-view:window-2']).toMatchObject({
			chatId: 'chat-retained',
		});
		expect(result.snapshot.surfaces['chat-view:window-overflow']).toBeUndefined();
	});

	it('accepts the maximum restore depth and falls back one level beyond it', () => {
		const accepted = parsePersistedWorkspaceLayout(
			JSON.stringify({
				version: 2,
				root: skewedTree(WORKSPACE_LAYOUT_MAX_PARSE_DEPTH),
				unplacedTerminalIds: [],
			}),
		);
		expect(accepted.source).toBe('valid');

		const rejected = parsePersistedWorkspaceLayout(
			JSON.stringify({
				version: 2,
				root: skewedTree(WORKSPACE_LAYOUT_MAX_PARSE_DEPTH + 1),
				unplacedTerminalIds: [],
			}),
		);
		expect(rejected).toEqual({ source: 'fallback', snapshot: canonicalWorkspaceSnapshot() });
	});

	it('bounds total restored nodes before resource-ceiling repair', () => {
		const largestFullTreeBelowBudget = WORKSPACE_LAYOUT_MAX_PARSE_NODES - 1;
		const accepted = parsePersistedWorkspaceLayout(
			JSON.stringify({
				version: 2,
				root: fullTreeWithNodes(largestFullTreeBelowBudget),
				unplacedTerminalIds: [],
			}),
		);
		expect(accepted.source).toBe('valid');
		expect(collectWindowNodes(accepted.snapshot.desktopRoot)).toHaveLength(
			WORKSPACE_WINDOW_RESOURCE_CEILING,
		);

		const firstFullTreeAboveBudget = WORKSPACE_LAYOUT_MAX_PARSE_NODES + 1;
		const rejected = parsePersistedWorkspaceLayout(
			JSON.stringify({
				version: 2,
				root: fullTreeWithNodes(firstFullTreeAboveBudget),
				unplacedTerminalIds: [],
			}),
		);
		expect(rejected).toEqual({ source: 'fallback', snapshot: canonicalWorkspaceSnapshot() });
	});

	it.each(['order', 'mru'] as const)(
		'accepts the per-window %s budget and truncates the next reference',
		(field) => {
			const refs: PersistedWorkspaceSurfaceRef[] = Array.from(
				{ length: WORKSPACE_LAYOUT_MAX_TAB_REFS },
				(_, index) =>
					index === 0
						? { type: 'chat', chatId: 'chat-budget' }
						: { type: 'terminal', terminalId: `terminal-budget-${index}` },
			);
			const root = {
				type: 'window' as const,
				id: 'window-main',
				order: refs,
				active: refs[0],
				mru: field === 'mru' ? refs : [],
			};

			const accepted = parsePersistedWorkspaceLayout(
				JSON.stringify({ version: 2, root, unplacedTerminalIds: [] }),
			);
			expect(accepted.source).toBe('valid');

			const oversizedRoot = {
				...root,
				[field]: [...refs, { type: 'terminal', terminalId: 'terminal-over-budget' }],
			};
			const truncated = parsePersistedWorkspaceLayout(
				JSON.stringify({ version: 2, root: oversizedRoot, unplacedTerminalIds: [] }),
			);
			expect(truncated.source).toBe('valid');
			const restoredWindow = windowNodeById(truncated.snapshot.desktopRoot, 'window-main');
			expect(restoredWindow?.tabs.order).toHaveLength(WORKSPACE_LAYOUT_MAX_TAB_REFS);
			expect(restoredWindow?.tabs.mru).toHaveLength(WORKSPACE_LAYOUT_MAX_TAB_REFS);
			expect(truncated.snapshot.surfaces['terminal:terminal-over-budget']).toBeUndefined();
		},
	);

	it('truncates persisted unplaced terminals at the parse budget', () => {
		const terminalIds = Array.from(
			{ length: WORKSPACE_LAYOUT_MAX_UNPLACED_TERMINALS + 1 },
			(_, index) => `terminal-unplaced-${index}`,
		);
		const result = parsePersistedWorkspaceLayout(
			JSON.stringify({
				version: 2,
				root: persistedWindow(1),
				unplacedTerminalIds: terminalIds,
			}),
		);

		expect(result.source).toBe('valid');
		expect(result.snapshot.unplacedTerminalIds).toEqual(
			terminalIds.slice(0, WORKSPACE_LAYOUT_MAX_UNPLACED_TERMINALS),
		);
	});

	it('falls back for malformed current roots and unsupported versions', () => {
		for (const raw of [
			{ version: 2, root: null, unplacedTerminalIds: [] },
			{ version: 3, root: null },
		]) {
			const result = parsePersistedWorkspaceLayout(JSON.stringify(raw));
			expect(result.source).toBe('fallback');
			expect(result.snapshot).toEqual(canonicalWorkspaceSnapshot());
		}
	});

	it('falls back when restored topology has no Chat view', () => {
		const result = parsePersistedWorkspaceLayout(
			JSON.stringify({
				version: 2,
				root: {
					type: 'window',
					id: 'window-main',
					order: [{ type: 'singleton', kind: 'git' }],
					active: { type: 'singleton', kind: 'git' },
					mru: [],
				},
				unplacedTerminalIds: [],
			}),
		);

		expect(result.source).toBe('fallback');
		expect(result.snapshot).toEqual(canonicalWorkspaceSnapshot());
	});

	it('omits fullscreen, files, dialog, mobile, and focus projections from serialization', () => {
		const fileSnapshot = reduceWorkspaceLayout(canonicalWorkspaceSnapshot(), [
			{
				type: 'register-surface',
				surface: { id: 'file:f1', type: 'file', fileSessionId: 'f1' },
				windowId: CANONICAL_WINDOW_ID,
			},
		]);
		const value = serializeWorkspaceLayout({
			...fileSnapshot,
			fullscreenWindowId: CANONICAL_WINDOW_ID,
			dialogFileSurfaceId: 'file:f1',
			mobileActiveSurfaceId: 'file:f1',
			mobileOnlySurfaceIds: ['file:f1'],
		});
		const serialized = JSON.stringify(value);
		expect(serialized).not.toContain('fullscreen');
		expect(serialized).not.toContain('dialog');
		expect(serialized).not.toContain('mobile');
		expect(serialized).not.toContain('file:f1');
	});

	it('uses the one-Chat-window canonical layout when storage is absent', () => {
		const result = parsePersistedWorkspaceLayout(null);
		expect(result).toEqual({ source: 'absent', snapshot: canonicalWorkspaceSnapshot() });
	});
});

it('preserves a merged window with more than 256 persisted tabs', () => {
	const terminals = (prefix: string) =>
		Array.from({ length: 200 }, (_, i) => ({ type: 'terminal' as const, terminalId: prefix + i }));
	const left = [{ type: 'chat', chatId: null }, ...terminals('left-')];
	const right = terminals('right-');
	const raw = JSON.stringify({
		version: 2,
		root: {
			type: 'partition',
			id: 'partition-root',
			direction: 'horizontal',
			ratio: 0.5,
			children: [
				{ type: 'window', id: 'window-left', order: left, active: left[0], mru: left },
				{ type: 'window', id: 'window-right', order: right, active: right[0], mru: right },
			],
		},
		unplacedTerminalIds: [],
	});
	const original = parsePersistedWorkspaceLayout(raw);
	expect(original.source).toBe('valid');
	const merged = reduceWorkspaceLayout(original.snapshot, [
		{ type: 'merge-window', sourceWindowId: 'window-right', destinationWindowId: 'window-left' },
	]);
	const restored = parsePersistedWorkspaceLayout(JSON.stringify(serializeWorkspaceLayout(merged)));
	expect(restored.source).toBe('valid');
	expect(windowNodeById(restored.snapshot.desktopRoot, 'window-left')?.tabs.order).toHaveLength(
		401,
	);
	expect(restored.snapshot.surfaces).toEqual(merged.surfaces);
});

it('bounds persisted tab references across the workspace rather than per window', () => {
	const makeWindow = (id: string) => {
		const order = Array.from({ length: WORKSPACE_LAYOUT_MAX_TAB_REFS }, (_, index) =>
			index === 0
				? { type: 'chat', chatId: null }
				: { type: 'terminal', terminalId: id + '-' + index },
		);
		return { type: 'window', id, order, mru: order, active: order[0] };
	};
	const parsed = parsePersistedWorkspaceLayout(
		JSON.stringify({
			version: 2,
			root: {
				type: 'partition',
				id: 'partition-root',
				direction: 'horizontal',
				ratio: 0.5,
				children: [makeWindow('window-left'), makeWindow('window-right')],
			},
			unplacedTerminalIds: [],
		}),
	);
	expect(parsed.source).toBe('valid');
	expect(
		collectWindowNodes(parsed.snapshot.desktopRoot).flatMap((window) => window.tabs.order),
	).toHaveLength(WORKSPACE_LAYOUT_MAX_TAB_REFS);
});

const chatRef = (chatId: string | null): PersistedWorkspaceSurfaceRef => ({ type: 'chat', chatId });
const runRef = (runId: string): PersistedWorkspaceSurfaceRef => ({ type: 'workflow-run', runId });
const termRef = (terminalId: string): PersistedWorkspaceSurfaceRef => ({
	type: 'terminal',
	terminalId,
});
const editorRef = (draftId: string): PersistedWorkspaceSurfaceRef => ({
	type: 'workflow-editor',
	draftId,
});
const gitRef: PersistedWorkspaceSurfaceRef = { type: 'singleton', kind: 'git' };
const winNode = (
	id: string,
	order: readonly PersistedWorkspaceSurfaceRef[],
	active: PersistedWorkspaceSurfaceRef | null,
	mru: readonly PersistedWorkspaceSurfaceRef[] = [],
): PersistedWorkspaceLayoutNode => ({
	type: 'window',
	id,
	order: [...order],
	active,
	mru: [...mru],
});
const tabsOf = (
	order: string[],
	activeId: string,
	mru: string[],
): { order: string[]; activeId: string; mru: string[] } => ({ order, activeId, mru });
const v2Json = (root: PersistedWorkspaceLayoutNode): string =>
	JSON.stringify({ version: 2, root, unplacedTerminalIds: [] });
const winTabs = (snapshot: WorkspaceLayoutSnapshot, id: string) =>
	windowNodeById(snapshot.desktopRoot, id as `window-${string}`)?.tabs;

describe('workflow surface persistence', () => {
	it('round-trips the workflow editor and live run descriptors with tab order and focus', () => {
		const editor = workflowEditorSurface('draft-synthetic');
		const run = workflowRunSurface('run-synthetic');
		const refsA: PersistedWorkspaceSurfaceRef[] = [chatRef(null), editorRef(editor.draftId)];
		const refsB: PersistedWorkspaceSurfaceRef[] = [
			runRef(run.runId),
			{ type: 'singleton', kind: 'files' },
		];
		const root: PersistedWorkspaceLayoutNode = {
			type: 'partition',
			id: 'partition-workflows',
			direction: 'horizontal',
			ratio: 0.5,
			children: [
				winNode(CANONICAL_WINDOW_ID, refsA, refsA[1], [refsA[1], refsA[0]]),
				winNode('window-run-synthetic', refsB, refsB[0], refsB),
			],
		};
		const restored = parsePersistedWorkspaceLayout(v2Json(root));
		expect(restored.source).toBe('valid');
		expect(restored.snapshot.surfaces).toMatchObject({
			[editor.id]: editor,
			[run.id]: run,
		});
		expect(serializeWorkspaceLayout(restored.snapshot)).toEqual(JSON.parse(v2Json(root)));
	});

	it('drops malformed workflow references without discarding the layout', () => {
		const restored = parsePersistedWorkspaceLayout(
			JSON.stringify({
				version: 2,
				root: {
					type: 'window',
					id: CANONICAL_WINDOW_ID,
					order: [
						{ type: 'chat', chatId: null },
						{ type: 'workflow-editor', draftId: '' },
						{ type: 'workflow-run' },
					],
					active: { type: 'chat', chatId: null },
					mru: [],
				},
				unplacedTerminalIds: [],
			}),
		);
		expect(restored.source).toBe('valid');
		expect(Object.keys(restored.snapshot.surfaces)).toEqual([CANONICAL_CHAT_SURFACE_ID]);
	});

	it('allows workflow surfaces as mobile-only presentations', () => {
		const editor = workflowEditorSurface('draft-mobile');
		const snapshot = reduceWorkspaceLayout(canonicalWorkspaceSnapshot(), [
			{ type: 'register-surface', surface: editor },
			{ type: 'set-mobile-presentation', activeId: editor.id, returnStack: [] },
		]);
		expect(snapshot.mobileOnlySurfaceIds).toEqual([editor.id]);
	});
});

describe('legacy workflows surface references', () => {
	it('drops a workflows tab next to other tabs and keeps the active tab and window sizes', () => {
		const restored = parsePersistedWorkspaceLayout(
			JSON.stringify({
				version: 2,
				root: {
					type: 'partition',
					id: 'partition-root',
					direction: 'horizontal',
					ratio: 0.72,
					children: [
						{
							type: 'window',
							id: CANONICAL_WINDOW_ID,
							order: [
								{ type: 'chat', chatId: 'chat-legacy' },
								{ type: 'singleton', kind: 'workflows' },
								{ type: 'singleton', kind: 'files' },
							],
							active: { type: 'singleton', kind: 'files' },
							mru: [
								{ type: 'singleton', kind: 'files' },
								{ type: 'singleton', kind: 'workflows' },
								{ type: 'chat', chatId: 'chat-legacy' },
							],
						},
						{
							type: 'window',
							id: 'window-side',
							order: [{ type: 'terminal', terminalId: 'terminal-side' }],
							active: { type: 'terminal', terminalId: 'terminal-side' },
							mru: [{ type: 'terminal', terminalId: 'terminal-side' }],
						},
					],
				},
				unplacedTerminalIds: [],
			}),
		);

		expect(restored.source).toBe('valid');
		expect(restored.snapshot.surfaces['singleton:workflows']).toBeUndefined();
		expect(windowNodeById(restored.snapshot.desktopRoot, CANONICAL_WINDOW_ID)?.tabs).toEqual({
			order: [CANONICAL_CHAT_SURFACE_ID, 'singleton:files'],
			activeId: 'singleton:files',
			mru: ['singleton:files', CANONICAL_CHAT_SURFACE_ID],
		});
		expect(restored.snapshot.desktopRoot).toMatchObject({
			type: 'partition',
			ratio: 0.72,
			children: [
				{ type: 'window', id: CANONICAL_WINDOW_ID },
				{ type: 'window', id: 'window-side' },
			],
		});
		expect(windowNodeById(restored.snapshot.desktopRoot, 'window-side')?.tabs.activeId).toBe(
			'terminal:terminal-side',
		);
	});

	it('drops a window that holds only workflows and keeps the rest of the layout', () => {
		const restored = parsePersistedWorkspaceLayout(
			JSON.stringify({
				version: 2,
				root: {
					type: 'partition',
					id: 'partition-root',
					direction: 'vertical',
					ratio: 0.65,
					children: [
						{
							type: 'window',
							id: CANONICAL_WINDOW_ID,
							order: [{ type: 'chat', chatId: 'chat-main' }],
							active: { type: 'chat', chatId: 'chat-main' },
							mru: [],
						},
						{
							type: 'partition',
							id: 'partition-inner',
							direction: 'horizontal',
							ratio: 0.4,
							children: [
								{
									type: 'window',
									id: 'window-workflows',
									order: [{ type: 'singleton', kind: 'workflows' }],
									active: { type: 'singleton', kind: 'workflows' },
									mru: [{ type: 'singleton', kind: 'workflows' }],
								},
								{
									type: 'window',
									id: 'window-side',
									order: [{ type: 'singleton', kind: 'git' }],
									active: { type: 'singleton', kind: 'git' },
									mru: [],
								},
							],
						},
					],
				},
				unplacedTerminalIds: [],
			}),
		);

		expect(restored.source).toBe('valid');
		expect(restored.snapshot.surfaces['singleton:workflows']).toBeUndefined();
		expect(collectWindowNodes(restored.snapshot.desktopRoot).map((window) => window.id)).toEqual([
			CANONICAL_WINDOW_ID,
			'window-side',
		]);
		expect(restored.snapshot.desktopRoot).toMatchObject({
			type: 'partition',
			ratio: 0.65,
			children: [
				{ type: 'window', id: CANONICAL_WINDOW_ID },
				{ type: 'window', id: 'window-side' },
			],
		});
		expect(windowNodeById(restored.snapshot.desktopRoot, CANONICAL_WINDOW_ID)?.tabs.activeId).toBe(
			CANONICAL_CHAT_SURFACE_ID,
		);
		expect(restored.snapshot.surfaces['singleton:git']).toEqual({
			id: 'singleton:git',
			type: 'singleton',
			kind: 'git',
		});
	});

	it('falls back to the canonical layout when the only window holds only workflows', () => {
		const restored = parsePersistedWorkspaceLayout(
			JSON.stringify({
				version: 2,
				root: {
					type: 'window',
					id: CANONICAL_WINDOW_ID,
					order: [{ type: 'singleton', kind: 'workflows' }],
					active: { type: 'singleton', kind: 'workflows' },
					mru: [{ type: 'singleton', kind: 'workflows' }],
				},
				unplacedTerminalIds: [],
			}),
		);

		expect(restored.source).toBe('fallback');
		expect(restored.snapshot).toEqual(canonicalWorkspaceSnapshot());
	});

	it('replaces a workflows active tab with the first remaining tab', () => {
		const restored = parsePersistedWorkspaceLayout(
			JSON.stringify({
				version: 2,
				root: {
					type: 'partition',
					id: 'partition-root',
					direction: 'horizontal',
					ratio: 0.58,
					children: [
						{
							type: 'window',
							id: CANONICAL_WINDOW_ID,
							order: [
								{ type: 'chat', chatId: 'chat-a' },
								{ type: 'singleton', kind: 'workflows' },
								{ type: 'singleton', kind: 'files' },
							],
							active: { type: 'singleton', kind: 'workflows' },
							mru: [
								{ type: 'singleton', kind: 'workflows' },
								{ type: 'singleton', kind: 'files' },
								{ type: 'chat', chatId: 'chat-a' },
							],
						},
						{
							type: 'window',
							id: 'window-side',
							order: [{ type: 'terminal', terminalId: 'terminal-a' }],
							active: { type: 'terminal', terminalId: 'terminal-a' },
							mru: [],
						},
					],
				},
				unplacedTerminalIds: [],
			}),
		);

		expect(restored.source).toBe('valid');
		expect(windowNodeById(restored.snapshot.desktopRoot, CANONICAL_WINDOW_ID)?.tabs).toEqual({
			order: [CANONICAL_CHAT_SURFACE_ID, 'singleton:files'],
			activeId: CANONICAL_CHAT_SURFACE_ID,
			mru: [CANONICAL_CHAT_SURFACE_ID, 'singleton:files'],
		});
		expect(restored.snapshot.desktopRoot).toMatchObject({
			type: 'partition',
			ratio: 0.58,
		});
	});
});

describe('one conversation or workflow run per desktop window restore', () => {
	const sideWindow = winNode('window-side', [chatRef('chat-side')], chatRef('chat-side'), [
		chatRef('chat-side'),
	]);
	const mainTabs = [
		{
			name: 'active run over Chat',
			order: [chatRef('c1'), gitRef, runRef('r1'), termRef('t1')],
			active: runRef('r1'),
			mru: [runRef('r1'), chatRef('c1')],
			expected: tabsOf(['singleton:git', 'workflow-run:r1', 'terminal:t1'], 'workflow-run:r1', [
				'workflow-run:r1',
				'singleton:git',
				'terminal:t1',
			]),
		},
		{
			name: 'active Chat over runs',
			order: [runRef('r1'), chatRef('c1'), runRef('r2'), termRef('t1')],
			active: chatRef('c1'),
			mru: [chatRef('c1'), runRef('r2')],
			expected: tabsOf(['chat-view:window-main', 'terminal:t1'], 'chat-view:window-main', [
				'chat-view:window-main',
				'terminal:t1',
			]),
			chatId: 'c1',
		},
		{
			name: 'MRU run over older run when editor is active, editor stays selected',
			order: [runRef('r1'), editorRef('d1'), runRef('r2')],
			active: editorRef('d1'),
			mru: [editorRef('d1'), runRef('r2'), runRef('r1')],
			expected: tabsOf(['workflow-editor:d1', 'workflow-run:r2'], 'workflow-editor:d1', [
				'workflow-editor:d1',
				'workflow-run:r2',
			]),
		},
		{
			name: 'order fallback when active and MRU lack placeable conversations',
			order: [runRef('r-first'), chatRef('c1'), gitRef],
			active: termRef('missing'),
			mru: [],
			expected: tabsOf(['workflow-run:r-first', 'singleton:git'], 'workflow-run:r-first', [
				'workflow-run:r-first',
				'singleton:git',
			]),
		},
	];

	it.each(mainTabs)(
		'window conversation choice: $name',
		({ order, active, mru, expected, chatId }) => {
			const root: PersistedWorkspaceLayoutNode = {
				type: 'partition',
				id: 'partition-root',
				direction: 'horizontal',
				ratio: 0.5,
				children: [winNode('window-main', order, active, mru), sideWindow],
			};
			const result = parsePersistedWorkspaceLayout(v2Json(root));
			expect(result.source).toBe('valid');
			expect(winTabs(result.snapshot, 'window-main')).toEqual(expected);
			const chatSurface = result.snapshot.surfaces['chat-view:window-main'];
			if (expected.order.includes('chat-view:window-main')) {
				expect(chatSurface).toMatchObject({ chatId: chatId ?? null });
			} else {
				expect(chatSurface).toBeUndefined();
			}
			const serialized = serializeWorkspaceLayout(result.snapshot);
			const reparsed = parsePersistedWorkspaceLayout(JSON.stringify(serialized));
			expect(reparsed.source).toBe('valid');
			expect(serializeWorkspaceLayout(reparsed.snapshot)).toEqual(serialized);
		},
	);

	const pairTabs = [
		{
			name: 'run discarded by a is placeable in b',
			a: winNode('window-a', [chatRef('c1'), runRef('r1')], chatRef('c1')),
			b: winNode('window-b', [runRef('r1'), gitRef], runRef('r1')),
			expectedA: tabsOf(['chat-view:window-a'], 'chat-view:window-a', ['chat-view:window-a']),
			expectedB: tabsOf(['workflow-run:r1', 'singleton:git'], 'workflow-run:r1', [
				'workflow-run:r1',
				'singleton:git',
			]),
			expectedChats: { 'window-a': 'c1' } as Record<string, string>,
			extra: [] as PersistedWorkspaceLayoutNode[],
			missing: [] as string[],
		},
		{
			name: 'chat discarded by a does not block b from keeping that chatId',
			a: winNode('window-a', [chatRef('cx'), runRef('ra')], runRef('ra')),
			b: winNode('window-b', [chatRef('cx')], chatRef('cx')),
			expectedA: tabsOf(['workflow-run:ra'], 'workflow-run:ra', ['workflow-run:ra']),
			expectedB: tabsOf(['chat-view:window-b'], 'chat-view:window-b', ['chat-view:window-b']),
			expectedChats: { 'window-b': 'cx' } as Record<string, string>,
			extra: [] as PersistedWorkspaceLayoutNode[],
			missing: [] as string[],
		},
		{
			name: 'run claimed by a falls back to MRU run in b and collapses duplicate-only window',
			a: winNode('window-a', [runRef('r1')], runRef('r1')),
			b: winNode('window-b', [runRef('r1'), runRef('r2'), termRef('tb')], runRef('r1'), [
				runRef('r1'),
				runRef('r2'),
				termRef('tb'),
			]),
			expectedA: tabsOf(['workflow-run:r1'], 'workflow-run:r1', ['workflow-run:r1']),
			expectedB: tabsOf(['workflow-run:r2', 'terminal:tb'], 'workflow-run:r2', [
				'workflow-run:r2',
				'terminal:tb',
			]),
			expectedChats: {} as Record<string, string>,
			extra: [winNode('window-c', [runRef('r1')], runRef('r1'))] as PersistedWorkspaceLayoutNode[],
			missing: ['window-c'],
		},
		{
			name: 'duplicate run drops while unrelated active singleton stays selected',
			a: winNode('window-a', [runRef('r1'), gitRef], gitRef),
			b: winNode('window-b', [runRef('r1'), { type: 'singleton', kind: 'files' }], runRef('r1')),
			expectedA: tabsOf(['workflow-run:r1', 'singleton:git'], 'singleton:git', [
				'singleton:git',
				'workflow-run:r1',
			]),
			expectedB: tabsOf(['singleton:files'], 'singleton:files', ['singleton:files']),
			expectedChats: {} as Record<string, string>,
			extra: [] as PersistedWorkspaceLayoutNode[],
			missing: [] as string[],
		},
	];

	it.each(pairTabs)(
		'cross-window placement: $name',
		({ a, b, expectedA, expectedB, expectedChats, extra, missing }) => {
			const result = parsePersistedWorkspaceLayout(
				v2Json(balancedTree([a, b, ...extra, sideWindow])),
			);
			expect(result.source).toBe('valid');
			expect(winTabs(result.snapshot, 'window-a')).toEqual(expectedA);
			expect(winTabs(result.snapshot, 'window-b')).toEqual(expectedB);
			for (const [windowId, tabs] of [
				['window-a', expectedA],
				['window-b', expectedB],
			] as const) {
				const chatSurfaceId = `chat-view:${windowId}`;
				const surface = result.snapshot.surfaces[chatSurfaceId];
				if (tabs?.order.includes(chatSurfaceId)) {
					expect(surface?.type).toBe('chat');
					if (windowId in expectedChats)
						expect(surface).toMatchObject({ chatId: expectedChats[windowId] });
				} else {
					expect(surface).toBeUndefined();
				}
			}
			for (const windowId of missing) {
				expect(
					windowNodeById(result.snapshot.desktopRoot, windowId as `window-${string}`),
				).toBeNull();
			}
		},
	);

	it('keeps overflow runs out of surviving windows when enforcing the window ceiling', () => {
		const ceiling = WORKSPACE_WINDOW_RESOURCE_CEILING;
		const first = winNode('window-first', [chatRef('c0'), gitRef], chatRef('c0'));
		const runWindow = winNode('window-run', [runRef('r-kept')], runRef('r-kept'));
		const middle = Array.from({ length: ceiling - 2 }, (_, index) =>
			winNode(`window-m${index}`, [chatRef(`cm-${index}`)], chatRef(`cm-${index}`)),
		);
		const overflowA = winNode(
			'window-overflow-a',
			[runRef('r-over-a'), termRef('ta')],
			runRef('r-over-a'),
		);
		const overflowB = winNode(
			'window-overflow-b',
			[runRef('r-kept'), termRef('tb')],
			runRef('r-kept'),
		);
		const result = parsePersistedWorkspaceLayout(
			v2Json(balancedTree([first, runWindow, ...middle, overflowA, overflowB])),
		);
		expect(result.source).toBe('valid');
		expect(collectWindowNodes(result.snapshot.desktopRoot)).toHaveLength(ceiling);
		expect(winTabs(result.snapshot, 'window-first')?.order).toEqual([
			'chat-view:window-first',
			'singleton:git',
			'terminal:tb',
			'terminal:ta',
		]);
		expect(winTabs(result.snapshot, 'window-run')?.order).toEqual(['workflow-run:r-kept']);
		expect(result.snapshot.surfaces['workflow-run:r-over-a']).toBeUndefined();
	});
});
