const COMPOSER_INPUT_SELECTOR = '[data-composer-plain-input], [data-composer-markdown-editor]';
const COARSE_PRIMARY_POINTER_QUERY = '(pointer: coarse)';

export function preserveComposerFocusOnMouseDown(event: MouseEvent): void {
	if (event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) {
		return;
	}
	if (
		typeof window === 'undefined' ||
		typeof window.matchMedia !== 'function' ||
		!window.matchMedia(COARSE_PRIMARY_POINTER_QUERY).matches
	) {
		return;
	}
	const active = document.activeElement;
	if (!(active instanceof HTMLElement) || !active.closest(COMPOSER_INPUT_SELECTOR)) {
		return;
	}
	event.preventDefault();
}
