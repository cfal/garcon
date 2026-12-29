export function isOffViewportRootPointerEvent(event: Event): boolean {
	if (!('clientX' in event && 'clientY' in event)) return false;
	const { clientX, clientY, target } = event;
	if (typeof clientX !== 'number' || typeof clientY !== 'number') return false;
	if (clientX >= 0 && clientY >= 0) return false;
	return target instanceof Element &&
		(target === target.ownerDocument.documentElement || target === target.ownerDocument.body);
}

type OutsideHandler = (event: PointerEvent) => void;

export function guardInteractOutside(
	getOnInteractOutside?: () => OutsideHandler | undefined,
): OutsideHandler {
	return (event) => {
		if (isOffViewportRootPointerEvent(event)) {
			event.preventDefault();
			return;
		}
		getOnInteractOutside?.()?.(event);
	};
}
