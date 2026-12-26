const COMPOSER_INPUT_SELECTOR = '[data-composer-plain-input], [data-composer-markdown-editor]';
const COARSE_PRIMARY_POINTER_QUERY = '(pointer: coarse)';

let pendingComposerFocusTarget: HTMLElement | null = null;

function isCoarsePrimaryPointer(): boolean {
	return (
		typeof window !== 'undefined' &&
		typeof window.matchMedia === 'function' &&
		window.matchMedia(COARSE_PRIMARY_POINTER_QUERY).matches
	);
}

function isDraggableTarget(target: EventTarget | null): boolean {
	if (!(target instanceof Element)) return false;
	return (
		(target instanceof HTMLElement && target.draggable) ||
		Boolean(target.closest('[draggable="true"]'))
	);
}

export function clearPendingComposerFocus(): void {
	pendingComposerFocusTarget = null;
}

export function preserveComposerFocusOnMouseDown(event: MouseEvent): void {
	pendingComposerFocusTarget = null;
	if (event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) {
		return;
	}
	if (!isCoarsePrimaryPointer()) {
		return;
	}
	const active = document.activeElement;
	if (!(active instanceof HTMLElement) || !active.closest(COMPOSER_INPUT_SELECTOR)) {
		return;
	}
	if (isDraggableTarget(event.currentTarget)) {
		pendingComposerFocusTarget = active;
		return;
	}
	event.preventDefault();
}

export function restorePendingComposerFocusOnClick(): void {
	const target = pendingComposerFocusTarget;
	pendingComposerFocusTarget = null;
	if (!target || !isCoarsePrimaryPointer()) return;
	if (!target.isConnected || target.closest('[hidden], [inert]') || target.matches(':disabled')) {
		return;
	}
	if (document.activeElement !== target) {
		target.focus({ preventScroll: true });
	}
}
