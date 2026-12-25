import type { FilePlacementResult } from '$lib/files/sessions/file-session-registry.svelte.js';
import type { FileDialogCoordinator } from '../file-dialog-coordinator.js';
import { fileSurfaceId, type DesktopPlacement } from '../surface-types.js';
import type { WorkspacePublication } from '../workspace-commit.js';
import { requireWorkspaceNewWindowEdge } from '../workspace-split-blocked-error.js';
import type { PlacementContext } from './placement-context.js';
import { planInNewWindow, planInWindow, planOnMobile } from './placement-plans.js';

export class FilePlacementService {
	constructor(
		private readonly context: PlacementContext,
		private readonly dialog: Pick<FileDialogCoordinator, 'placeNew'>,
	) {}

	async place(
		sessionId: string,
		destination: DesktopPlacement = { type: 'dialog' },
		publication?: WorkspacePublication,
	): Promise<FilePlacementResult> {
		const { context } = this;
		const id = fileSurfaceId(sessionId);
		if (context.layout.surface(id)) {
			publication?.publish();
			await this.focus(sessionId);
			return 'placed';
		}
		if (context.isMobile()) return this.placeOnMobile(sessionId, id, publication);
		if (destination.type === 'dialog') return this.dialog.placeNew(sessionId, publication);
		context.cancelDrag();
		const surface = { id, type: 'file' as const, fileSessionId: sessionId };
		const target =
			destination.type === 'new-window'
				? { ...destination, ids: context.newWindowIds() }
				: destination;
		const current = await context.commit(
			(latest) => {
				if (target.type === 'new-window') {
					const anchor = context.resolveWindow(latest, target.anchorWindowId);
					if (context.isWindowReserved(anchor)) return [];
					const edge = requireWorkspaceNewWindowEdge(context.resolveSplitAdmission, latest, anchor);
					return edge ? planInNewWindow(surface, anchor, edge, target.ids) : [];
				}
				const windowId = context.resolveWindow(latest, target.windowId);
				return context.isWindowReserved(windowId) ? [] : planInWindow(surface, windowId);
			},
			{ publication },
		);
		if (!context.layout.surface(id)) throw new Error(`File surface was not placed: ${id}`);
		if (current) context.present(id);
		return 'placed';
	}

	async focus(sessionId: string): Promise<void> {
		const surfaceId = fileSurfaceId(sessionId);
		if (this.context.layout.snapshot.dialogFileSurfaceId === surfaceId) {
			this.context.present(surfaceId);
			return;
		}
		if (
			this.context.layout.snapshot.mobileOnlySurfaceIds.includes(surfaceId) ||
			this.context.isMobile()
		) {
			this.context.cancelDrag();
			const returnStack = this.context.returnStackForTransient({
				id: surfaceId,
				type: 'file',
				fileSessionId: sessionId,
			});
			const current = await this.context.commit([
				{ type: 'set-mobile-presentation', activeId: surfaceId, returnStack },
			]);
			if (current) this.context.present(surfaceId);
			return;
		}
		await this.context.focusSurface(surfaceId);
	}

	async placeOnMobile(
		sessionId: string,
		surfaceId: string,
		publication?: WorkspacePublication,
	): Promise<FilePlacementResult> {
		this.context.cancelDrag();
		const surface = { id: surfaceId, type: 'file' as const, fileSessionId: sessionId };
		const returnStack = this.context.returnStackForTransient(surface);
		const current = await this.context.commit(
			planOnMobile(this.context.layout.snapshot, surface, returnStack),
			{ publication },
		);
		if (current) this.context.present(surfaceId);
		return 'placed';
	}
}
