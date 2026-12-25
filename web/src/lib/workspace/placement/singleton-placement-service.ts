import { planInWindow, planInNewWindow } from './placement-plans.js';
import type { PlacementContext } from './placement-context.js';
import {
	portableSingletonDescriptor,
	singletonSurfaceId,
	type PortableSingletonKind,
	type WorkspaceWindowId,
} from '../surface-types.js';
import { collectWindowNodes, windowIdOfSurface, windowNodeById } from '../window-tree.js';
import {
	requireWorkspaceNewWindowEdge,
	WorkspaceSplitBlockedError,
} from '../workspace-split-blocked-error.js';

interface SingletonPlacementDeps extends PlacementContext {
	currentWindowId(): WorkspaceWindowId;
	focusMobileSingleton(kind: PortableSingletonKind): Promise<void>;
}

export class SingletonPlacementService {
	constructor(private readonly deps: SingletonPlacementDeps) {}

	async openAsTab(
		kind: PortableSingletonKind,
		windowId: WorkspaceWindowId,
	): Promise<void> {
		const surfaceId = singletonSurfaceId(kind);
		if (this.deps.isSurfaceReserved(surfaceId)) return;
		if (this.deps.isMobile()) {
			await this.deps.focusMobileSingleton(kind);
			return;
		}
		this.deps.cancelDrag();
		const current = await this.deps.commit((latest) => {
			if (!windowNodeById(latest.desktopRoot, windowId) || this.deps.isWindowReserved(windowId)) {
				return [];
			}
			const existingWindowId = windowIdOfSurface(latest.desktopRoot, surfaceId);
			if (existingWindowId === windowId) {
				return [{ type: 'activate-window-tab', windowId, surfaceId }];
			}
			if (latest.surfaces[surfaceId]) {
				return [{ type: 'move-tab', surfaceId, destinationWindowId: windowId }];
			}
			return planInWindow(portableSingletonDescriptor(kind), windowId);
		});
		if (current && this.deps.layout.surface(surfaceId)) this.deps.present(surfaceId);
	}

	private async openInNewWindow(kind: PortableSingletonKind): Promise<void> {
		if (this.deps.isMobile()) {
			await this.deps.focusMobileSingleton(kind);
			return;
		}
		const surfaceId = singletonSurfaceId(kind);
		if (this.deps.isSurfaceReserved(surfaceId)) return;
		if (this.deps.layout.surface(surfaceId)) {
			await this.deps.focusSurface(surfaceId);
			return;
		}
		const ids = this.deps.newWindowIds();
		this.deps.cancelDrag();
		const current = await this.deps.commit((latest) => {
			if (latest.surfaces[surfaceId] || this.deps.isSurfaceReserved(surfaceId)) return [];
			if (
				collectWindowNodes(latest.desktopRoot).every((workspaceWindow) =>
					this.deps.isWindowReserved(workspaceWindow.id),
				)
			) {
				return [];
			}
			const anchor = this.deps.resolveWindow(latest, this.deps.lastFocusedWindowId());
			if (this.deps.isWindowReserved(anchor)) return [];
			const edge = requireWorkspaceNewWindowEdge(this.deps.resolveSplitAdmission, latest, anchor);
			if (!edge) return [];
			return planInNewWindow(portableSingletonDescriptor(kind), anchor, edge, ids);
		});
		if (current && this.deps.layout.surface(surfaceId)) this.deps.present(surfaceId);
	}

	async open(kind: PortableSingletonKind): Promise<void> {
		try {
			await this.openInNewWindow(kind);
		} catch (error) {
			if (!(error instanceof WorkspaceSplitBlockedError)) throw error;
			await this.openAsTab(kind, this.deps.currentWindowId());
		}
	}
}
