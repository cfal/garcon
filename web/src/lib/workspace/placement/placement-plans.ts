import type {
	MobileReturnTarget,
	SurfaceDescriptor,
	WorkspaceLayoutMutation,
	WorkspaceLayoutSnapshot,
	WorkspaceWindowEdge,
	WorkspaceWindowId,
} from '../surface-types.js';
import type { newWindowIds } from './placement-context.js';

export function planInWindow(
	surface: SurfaceDescriptor,
	windowId: WorkspaceWindowId,
): WorkspaceLayoutMutation[] {
	return [
		{ type: 'register-surface', surface, windowId },
		{ type: 'activate-window-tab', windowId, surfaceId: surface.id },
	];
}

export function planInNewWindow(
	surface: SurfaceDescriptor,
	targetWindowId: WorkspaceWindowId,
	edge: WorkspaceWindowEdge,
	ids: ReturnType<typeof newWindowIds>,
): WorkspaceLayoutMutation[] {
	return [{ type: 'register-surface-in-new-window', surface, targetWindowId, edge, ...ids }];
}

export function planOnMobile(
	latest: WorkspaceLayoutSnapshot,
	surface: SurfaceDescriptor,
	returnStack: readonly MobileReturnTarget[],
): WorkspaceLayoutMutation[] {
	return [
		...(latest.surfaces[surface.id] ? [] : [{ type: 'register-surface' as const, surface }]),
		{ type: 'set-mobile-presentation', activeId: surface.id, returnStack },
	];
}
