import type { WorkspaceWindowEdge } from './surface-types.js';

export type WorkspaceWindowDropZone = WorkspaceWindowEdge | 'center';

export const WINDOW_DROP_RESULT_INSETS: Record<WorkspaceWindowDropZone, string> = {
	top: 'top-1.5 inset-x-1.5 bottom-1/2',
	bottom: 'bottom-1.5 inset-x-1.5 top-1/2',
	left: 'left-1.5 inset-y-1.5 right-1/2',
	right: 'right-1.5 inset-y-1.5 left-1/2',
	center: 'inset-1.5',
};

export function resolveWorkspaceWindowDropZone(
	rect: Pick<DOMRect, 'left' | 'top' | 'width' | 'height'>,
	clientX: number,
	clientY: number,
): WorkspaceWindowDropZone {
	if (rect.width <= 0 || rect.height <= 0) return 'center';
	const x = (clientX - rect.left) / rect.width;
	const y = (clientY - rect.top) / rect.height;
	const dx = Math.min(x, 1 - x);
	const dy = Math.min(y, 1 - y);
	if (Math.min(dx, dy) >= 1 / 3) return 'center';
	if (dx < dy) return x < 0.5 ? 'left' : 'right';
	return y < 0.5 ? 'top' : 'bottom';
}

export function dragLeftWorkspaceWindow(event: DragEvent): boolean {
	const currentTarget = event.currentTarget as HTMLElement;
	const relatedTarget = event.relatedTarget;
	if (relatedTarget instanceof Node) return !currentTarget.contains(relatedTarget);

	const rect = currentTarget.getBoundingClientRect();
	return (
		event.clientX < rect.left ||
		event.clientX >= rect.right ||
		event.clientY < rect.top ||
		event.clientY >= rect.bottom
	);
}
