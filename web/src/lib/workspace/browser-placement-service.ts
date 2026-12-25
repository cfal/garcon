import type { BrowserTabRef } from '$lib/browser/tabs/browser-tab-reference.js';
import {
	browserSurfaceDescriptor,
	type MobileReturnTarget,
	type SurfaceDescriptor,
	type WorkspaceLayoutReader,
	type WorkspaceLayoutSnapshot,
	type WorkspaceWindowId,
} from './surface-types.js';
import type { WorkspaceBrowserTabs } from './workspace-resource-ports.js';
import type { WorkspaceMutationPlan } from './workspace-transition-arbiter.js';

export interface BrowserPlacementDeps {
	layout: WorkspaceLayoutReader;
	browserTabs?: WorkspaceBrowserTabs;
	reservations: ReadonlySet<string>;
	isWindowReserved(windowId: WorkspaceWindowId): boolean;
	isMobile(): boolean;
	cancelWorkspaceDrag(): void;
	commit(plan: WorkspaceMutationPlan): Promise<boolean>;
	resolveWindowId(
		snapshot: WorkspaceLayoutSnapshot,
		preferred: WorkspaceWindowId,
	): WorkspaceWindowId;
	returnStackForTransient(surface: SurfaceDescriptor): readonly MobileReturnTarget[];
	focusSurface(surfaceId: string): Promise<void>;
	closeSurface(surfaceId: string): Promise<boolean>;
	present(surfaceId: string): void;
}

export class BrowserPlacementService {
	constructor(private readonly deps: BrowserPlacementDeps) {}

	async open(tab: BrowserTabRef, windowId: WorkspaceWindowId): Promise<void> {
		const surface = browserSurfaceDescriptor(tab);
		const surfaceId = surface.id;
		if (this.deps.reservations.has(surfaceId)) return;
		this.deps.cancelWorkspaceDrag();
		if (this.deps.isMobile()) {
			const returnStack = this.deps.returnStackForTransient(surface);
			const current = await this.deps.commit((latest) => [
				...(latest.surfaces[surfaceId] ? [] : [{ type: 'register-surface' as const, surface }]),
				{ type: 'set-mobile-presentation', activeId: surfaceId, returnStack },
			]);
			if (current && this.deps.layout.surface(surfaceId)) this.deps.present(surfaceId);
			return;
		}
		if (this.deps.layout.surface(surfaceId)) {
			await this.deps.focusSurface(surfaceId);
			return;
		}
		const current = await this.deps.commit((latest) => {
			if (latest.surfaces[surfaceId]) return [];
			const target = this.deps.resolveWindowId(latest, windowId);
			if (this.deps.isWindowReserved(target)) return [];
			return [
				{ type: 'register-surface', surface, windowId: target },
				{ type: 'activate-window-tab', windowId: target, surfaceId },
			];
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
