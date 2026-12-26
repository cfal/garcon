const NATIVE_CONTEXT_MENU_SELECTOR = [
	'input',
	'textarea',
	'select',
	'[contenteditable]:not([contenteditable="false"])',
	'.cm-content',
	'a[href]',
	'img',
	'.xterm',
	'[data-native-context-menu]',
].join(', ');

function isIosWebKit(): boolean {
	return (
		typeof CSS !== 'undefined' &&
		typeof CSS.supports === 'function' &&
		CSS.supports('-webkit-touch-callout', 'none')
	);
}

function targetElement(target: EventTarget | null): Element | null {
	if (target instanceof Element) return target;
	if (target instanceof Node) return target.parentElement;
	return null;
}

function hasPageTextSelection(): boolean {
	const selection = window.getSelection();
	if (!selection || selection.isCollapsed || selection.toString().length === 0) return false;
	const { anchorNode, focusNode } = selection;
	if (!anchorNode || !focusNode) return false;
	return document.contains(anchorNode) && document.contains(focusNode);
}

export function bindIosContextMenuSuppression(override?: boolean): (() => void) | undefined {
	if (typeof window === 'undefined') return undefined;
	if (!(override ?? isIosWebKit())) return undefined;

	function handler(event: MouseEvent): void {
		if (event.defaultPrevented) return;
		if (targetElement(event.target)?.closest(NATIVE_CONTEXT_MENU_SELECTOR)) return;
		if (hasPageTextSelection()) return;
		event.preventDefault();
	}

	window.addEventListener('contextmenu', handler);
	return () => {
		window.removeEventListener('contextmenu', handler);
	};
}
