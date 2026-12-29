export function isOffViewportRootPointerEvent(event: MouseEvent): boolean {
	if (event.clientX >= 0 && event.clientY >= 0) return false;
	if (!(event.target instanceof Element)) return false;
	const { documentElement, body } = event.target.ownerDocument;
	return event.target === documentElement || event.target === body;
}

type OutsideHandler = (event: PointerEvent) => void;

export function guardInteractOutside(
	event: PointerEvent,
	onInteractOutside?: OutsideHandler,
): void {
	if (isOffViewportRootPointerEvent(event)) {
		event.preventDefault();
		return;
	}
	onInteractOutside?.(event);
}
