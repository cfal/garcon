import type { WorkflowEditorSurfaceDescriptor, WorkspaceWindowId } from '../surface-types.js';
import type { PlacementContext } from './placement-context.js';
import { planInWindow, planOnMobile } from './placement-plans.js';

export async function openWorkflowEditor(
	context: PlacementContext,
	surface: WorkflowEditorSurfaceDescriptor,
	windowId: WorkspaceWindowId,
): Promise<void> {
	const { id } = surface;
	if (context.isSurfaceReserved(id)) return;
	const snapshot = context.layout.snapshot;
	if (snapshot.surfaces[id] && !context.isMobile() && !snapshot.mobileOnlySurfaceIds.includes(id)) {
		return context.focusSurface(id);
	}
	context.cancelDrag();
	const current = context.isMobile()
		? await context.commit((latest) =>
				planOnMobile(latest, surface, context.returnStackForTransient(surface)),
			)
		: await context.commit((latest) => {
				const target = context.resolveWindow(latest, windowId);
				if (context.isWindowReserved(target)) return [];
				return latest.surfaces[id]
					? [{ type: 'move-tab', surfaceId: id, destinationWindowId: target }]
					: planInWindow(surface, target);
			});
	if (current && context.layout.surface(id)) context.present(id);
}
