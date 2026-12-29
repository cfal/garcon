export function isOffViewportRootPointerEvent(event: Event): boolean {
	if (!('clientX' in event && 'clientY' in event)) return false;
	const { clientX, clientY, target } = event;
	if (typeof clientX !== 'number' || typeof clientY !== 'number') return false;
	if (clientX >= 0 && clientY >= 0) return false;
	return target instanceof Element &&
		(target === target.ownerDocument.documentElement || target === target.ownerDocument.body);
}

export function shouldIgnoreInteractOutside(event: Event, content: HTMLElement | null): boolean {
	if (isOffViewportRootPointerEvent(event)) return true;
	if (!content) return false;
	return (event.target instanceof Node && content.contains(event.target)) ||
		(typeof event.composedPath === 'function' && event.composedPath().includes(content));
}

type OutsideHandler = (event: PointerEvent) => void;

export function guardInteractOutside(
	getContent: () => HTMLElement | null,
	getOnInteractOutside?: () => OutsideHandler | undefined,
): OutsideHandler {
	return (event) => {
		if (shouldIgnoreInteractOutside(event, getContent())) {
			event.preventDefault();
			return;
		}
		getOnInteractOutside?.()?.(event);
	};
}
