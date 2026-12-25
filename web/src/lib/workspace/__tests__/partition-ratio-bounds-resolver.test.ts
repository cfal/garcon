import { beforeEach, describe, expect, it, vi } from 'vitest';
import type {
	DesktopWorkspaceNode,
	SurfaceDescriptor,
	WorkspaceLayoutSnapshot,
	WorkspacePartitionId,
	WorkspacePartitionNode,
	WorkspaceWindowNode,
} from '../surface-types';
import { MAX_PARTITION_RATIO, MIN_PARTITION_RATIO } from '../surface-types';
import {
	MIN_WINDOW_HEIGHT_PX,
	MIN_WINDOW_WIDTH_PX,
	WORKSPACE_RESIZE_BOUND_SAFETY_PX,
	createPartitionRatioBoundsResolver,
	type WorkspaceHostSize,
} from '../window-geometry-policy';
import { computeWindowRects } from '../window-tree';

vi.mock('../window-tree.js', async (importOriginal) => {
	const actual = await importOriginal<typeof import('../window-tree.js')>();
	return { ...actual, computeWindowRects: vi.fn(actual.computeWindowRects) };
});

function workspaceWindow(id: string): WorkspaceWindowNode {
	return {
		type: 'window',
		id: `window-${id}`,
		tabs: { order: [`file:${id}`], activeId: `file:${id}`, mru: [`file:${id}`] },
	};
}

function partition(
	id: string,
	direction: 'horizontal' | 'vertical',
	first: DesktopWorkspaceNode,
	second: DesktopWorkspaceNode,
): WorkspacePartitionNode {
	return {
		type: 'partition',
		id: `partition-${id}`,
		direction,
		ratio: 0.5,
		children: [first, second],
	};
}

function snapshot(desktopRoot: DesktopWorkspaceNode): WorkspaceLayoutSnapshot {
	const surfaces: Record<string, SurfaceDescriptor> = {};
	const visit = (node: DesktopWorkspaceNode): void => {
		if (node.type === 'partition') {
			visit(node.children[0]);
			visit(node.children[1]);
			return;
		}
		const [surfaceId] = node.tabs.order;
		surfaces[surfaceId!] = { id: surfaceId!, type: 'file', fileSessionId: surfaceId! };
	};
	visit(desktopRoot);
	return {
		desktopRoot,
		surfaces,
		fullscreenWindowId: null,
		dialogFileSurfaceId: null,
		mobileActiveSurfaceId: 'file:main',
		mobileOnlySurfaceIds: [],
		mobileReturnStack: [],
		unplacedTerminalIds: [],
	};
}

const host: WorkspaceHostSize = { width: 1000, height: 800 };
const requiredWidth = MIN_WINDOW_WIDTH_PX + WORKSPACE_RESIZE_BOUND_SAFETY_PX;
const requiredHeight = MIN_WINDOW_HEIGHT_PX + WORKSPACE_RESIZE_BOUND_SAFETY_PX;

const layout = snapshot(
	partition(
		'columns',
		'horizontal',
		workspaceWindow('main'),
		partition(
			'rows',
			'vertical',
			workspaceWindow('files'),
			partition('stack', 'horizontal', workspaceWindow('third'), workspaceWindow('fourth')),
		),
	),
);

describe('createPartitionRatioBoundsResolver', () => {
	let size: WorkspaceHostSize | null = host;

	beforeEach(() => {
		size = host;
		vi.mocked(computeWindowRects).mockClear();
	});

	const resolve = (partitionId: WorkspacePartitionId) =>
		createPartitionRatioBoundsResolver(() => size)(layout, partitionId);

	it('derives the bounds of a column split from the host width', () => {
		const bounds = resolve('partition-columns');

		expect(bounds?.currentRatio).toBe(0.5);
		expect(bounds?.bounds.min).toBeCloseTo(requiredWidth / host.width, 12);
		expect(bounds?.bounds.max).toBeCloseTo(1 - requiredWidth / (host.width * 0.5), 12);
		expect(bounds?.bounds.adjustable).toBe(true);
	});

	it('derives the bounds of a nested row split from the host height', () => {
		const bounds = resolve('partition-rows');

		expect(bounds?.bounds.min).toBeCloseTo(requiredHeight / host.height, 12);
		expect(bounds?.bounds.max).toBeCloseTo(1 - requiredHeight / host.height, 12);
		expect(bounds?.bounds.adjustable).toBe(true);
	});

	it('scales a nested split by the share of the host its parent gives it', () => {
		const bounds = resolve('partition-stack');

		expect(bounds?.bounds.min).toBeCloseTo(requiredWidth / (host.width * 0.5), 12);
		expect(bounds?.bounds.max).toBeCloseTo(1 - requiredWidth / (host.width * 0.5), 12);
	});

	it('keeps the committed ratio fixed when the nested split has no legal interval', () => {
		size = { width: 400, height: 800 };

		expect(resolve('partition-stack')).toEqual({
			currentRatio: 0.5,
			bounds: { min: 0.5, max: 0.5, adjustable: false },
		});
	});

	it('uses broad bounds until the host is measured', () => {
		size = null;

		expect(resolve('partition-columns')).toEqual({
			currentRatio: 0.5,
			bounds: { min: MIN_PARTITION_RATIO, max: MAX_PARTITION_RATIO, adjustable: true },
		});
	});

	it('returns null for a partition that the layout does not contain', () => {
		expect(resolve('partition-missing')).toBeNull();
	});

	it('follows the latest host measurement without measuring the layout again', () => {
		const resolver = createPartitionRatioBoundsResolver(() => size);

		const wide = resolver(layout, 'partition-columns');
		size = { width: 2000, height: 800 };
		const wider = resolver(layout, 'partition-columns');
		resolver(layout, 'partition-rows');

		expect(wide?.bounds.min).toBeCloseTo(requiredWidth / 1000, 12);
		expect(wider?.bounds.min).toBe(MIN_PARTITION_RATIO);
		expect(computeWindowRects).toHaveBeenCalledOnce();
	});

	it('measures each layout root once', () => {
		const resolver = createPartitionRatioBoundsResolver(() => size);
		const other = snapshot(
			partition('other', 'vertical', workspaceWindow('a'), workspaceWindow('b')),
		);

		resolver(layout, 'partition-columns');
		resolver(other, 'partition-other');
		resolver(layout, 'partition-rows');

		expect(computeWindowRects).toHaveBeenCalledTimes(2);
	});
});
