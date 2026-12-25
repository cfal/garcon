import { createPlacementHarness } from './placement-test-harness.js';
import { describe, expect, it, vi } from 'vitest';
import type { WorkspaceBrowserTabs } from '../workspace-resource-ports.js';
import { BrowserPlacementService } from '../placement/browser-placement-service.js';
import { createWorkspaceLayoutStore, reduceWorkspaceLayout } from '../workspace-layout.svelte.js';
import { browserSurfaceId, type WorkspaceLayoutSnapshot } from '../surface-types.js';
import { CANONICAL_WINDOW_ID } from '../canonical-layout.js';
import { planDesktopReturnMutations } from '../responsive-handoff.js';
import { serializeWorkspaceLayout } from '../layout-schema.js';
import { windowIdOfSurface } from '../window-tree.js';

const tab = { executorId: 'local', runtimeId: 'runtime-1', tabId: 'tab-1' };

function setup(mobile = false) {
	const layout = createWorkspaceLayoutStore();
	const browserTabs = {
		open: vi.fn<WorkspaceBrowserTabs['open']>(async () => tab),
		close: vi.fn<WorkspaceBrowserTabs['close']>(async () => undefined),
		release: vi.fn<WorkspaceBrowserTabs['release']>(),
	} satisfies WorkspaceBrowserTabs;
	const closeSurface = vi.fn(async (surfaceId: string) =>
		layout.publish(
			layout.revision,
			reduceWorkspaceLayout(layout.snapshot, [{ type: 'remove-surface', surfaceId }]),
		),
	);
	const present = vi.fn();
	const service = new BrowserPlacementService({
		...createPlacementHarness({ initial: layout.snapshot }).deps,
		layout,
		browserTabs,
		isWindowReserved: () => false,
		isMobile: () => mobile,
		cancelDrag: () => undefined,
		commit: async (plan) => {
			const mutations = typeof plan === 'function' ? plan(layout.snapshot) : plan;
			return layout.publish(layout.revision, reduceWorkspaceLayout(layout.snapshot, mutations));
		},
		resolveWindow: (_snapshot: WorkspaceLayoutSnapshot, preferred) => preferred ?? CANONICAL_WINDOW_ID,
		returnStackForTransient: () => [],
		focusSurface: vi.fn(async () => undefined),
		closeSurface,
		present,
	});
	return { layout, browserTabs, closeSurface, present, service };
}

describe('BrowserPlacementService', () => {
	it('creates a tab on the chosen executor and places one view of it', async () => {
		const { layout, browserTabs, present, service } = setup();
		await service.create('local', CANONICAL_WINDOW_ID);
		await service.open(tab, CANONICAL_WINDOW_ID);
		const surfaceId = browserSurfaceId(tab);
		expect(browserTabs.open).toHaveBeenCalledWith('local');
		expect(layout.surface(surfaceId)).toEqual({ id: surfaceId, type: 'browser', ...tab });
		expect(windowIdOfSurface(layout.snapshot.desktopRoot, surfaceId)).toBe(CANONICAL_WINDOW_ID);
		expect(present).toHaveBeenCalledWith(surfaceId);
		expect(JSON.stringify(serializeWorkspaceLayout(layout.snapshot))).not.toContain('browser');
	});

	it('closes the tab on its executor before removing the view', async () => {
		const { layout, browserTabs, closeSurface, service } = setup();
		await service.open(tab, CANONICAL_WINDOW_ID);
		await service.close(tab);
		expect(browserTabs.close).toHaveBeenCalledWith(tab);
		expect(closeSurface).toHaveBeenCalledWith(browserSurfaceId(tab));
		expect(layout.surface(browserSurfaceId(tab))).toBeNull();
	});

	it('presents a mobile-only view that returns to a window on desktop', async () => {
		const { layout, service } = setup(true);
		await service.open(tab, CANONICAL_WINDOW_ID);
		const surfaceId = browserSurfaceId(tab);
		expect(layout.snapshot.mobileOnlySurfaceIds).toEqual([surfaceId]);
		expect(layout.snapshot.mobileActiveSurfaceId).toBe(surfaceId);
		expect(planDesktopReturnMutations(layout.snapshot, [surfaceId])).toEqual([
			{ type: 'assign-to-window', surfaceId, destinationWindowId: CANONICAL_WINDOW_ID },
		]);
	});
});
