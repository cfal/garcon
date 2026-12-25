import { planInWindow, planOnMobile } from './placement-plans.js';
import type { PlacementContext } from './placement-context.js';
import type { BrowserTabRef } from '$lib/browser/tabs/browser-tab-reference.js';
import {
	browserSurfaceDescriptor,
	type WorkspaceWindowId,
} from '../surface-types.js';
import type { WorkspaceBrowserTabs } from '../workspace-resource-ports.js';

interface BrowserPlacementDeps extends PlacementContext {
	browserTabs?: WorkspaceBrowserTabs;
	closeSurface(surfaceId: string): Promise<boolean>;
}

export class BrowserPlacementService {
	constructor(private readonly deps: BrowserPlacementDeps) {}

	async open(tab: BrowserTabRef, windowId: WorkspaceWindowId): Promise<void> {
		const surface = browserSurfaceDescriptor(tab);
		const surfaceId = surface.id;
		if (this.deps.isSurfaceReserved(surfaceId)) return;
		this.deps.cancelDrag();
		if (this.deps.isMobile()) {
			const returnStack = this.deps.returnStackForTransient(surface);
			const current = await this.deps.commit((latest) => planOnMobile(latest, surface, returnStack));
			if (current && this.deps.layout.surface(surfaceId)) this.deps.present(surfaceId);
			return;
		}
		if (this.deps.layout.surface(surfaceId)) {
			await this.deps.focusSurface(surfaceId);
			return;
		}
		const current = await this.deps.commit((latest) => {
			if (latest.surfaces[surfaceId]) return [];
			const target = this.deps.resolveWindow(latest, windowId);
			if (this.deps.isWindowReserved(target)) return [];
			return planInWindow(surface, target);
		});
		if (current && this.deps.layout.surface(surfaceId)) this.deps.present(surfaceId);
	}

	async create(executorId: string, windowId: WorkspaceWindowId): Promise<BrowserTabRef> {
		const tab = await this.#browserTabs().open(executorId);
		await this.open(tab, windowId);
		return tab;
	}

	async close(tab: BrowserTabRef): Promise<void> {
		await this.#browserTabs().close(tab);
		const surfaceId = browserSurfaceDescriptor(tab).id;
		if (this.deps.layout.surface(surfaceId)) await this.deps.closeSurface(surfaceId);
	}

	#browserTabs(): WorkspaceBrowserTabs {
		const browserTabs = this.deps.browserTabs;
		if (!browserTabs) throw new Error('Browser tabs are not available in this workspace');
		return browserTabs;
	}
}
