import { isIosWebKit } from '$lib/layout/apple-touch-webkit.js';

const NATIVE_CONTEXT_MENU_SELECTOR = [
	'input',
	'textarea',
	'select',
	'[contenteditable]:not([contenteditable="false"])',
	'.cm-content',
	'a[href]',
	'img',
	'.xterm',
].join(', ');

function targetElement(target: EventTarget | null): Element | null {
	if (target instanceof Element) return target;
	if (target instanceof Node) return target.parentElement;
	return null;
}

function endpointTouchesTarget(target: Node, endpoint: Node | null): boolean {
	return endpoint !== null && (target.contains(endpoint) || endpoint.contains(target));
}

function selectionIntersectsTarget(selection: Selection, target: Node): boolean {
	if (typeof selection.getRangeAt === 'function' && selection.rangeCount > 0) {
		let checkedRanges = false;
		for (let index = 0; index < selection.rangeCount; index++) {
			const range = selection.getRangeAt(index);
			if (typeof range?.intersectsNode !== 'function') continue;
			checkedRanges = true;
			if (range.intersectsNode(target)) return true;
		}
		if (checkedRanges) return false;
	}
	if (typeof selection.containsNode === 'function') {
		return selection.containsNode(target, true);
	}
	return (
		endpointTouchesTarget(target, selection.anchorNode) ||
		endpointTouchesTarget(target, selection.focusNode)
	);
}

function hasSelectionAtTarget(target: EventTarget | null): boolean {
	if (!(target instanceof Node)) return false;
	const selection = window.getSelection();
	if (!selection || selection.isCollapsed || selection.toString().length === 0) return false;
	return selectionIntersectsTarget(selection, target);
}

export function bindIosContextMenuSuppression(override?: boolean): (() => void) | undefined {
	if (typeof window === 'undefined') return undefined;
	if (!(override ?? isIosWebKit())) return undefined;

	function handler(event: MouseEvent): void {
		if (event.defaultPrevented) return;
		if (targetElement(event.target)?.closest(NATIVE_CONTEXT_MENU_SELECTOR)) return;
		if (hasSelectionAtTarget(event.target)) return;
		event.preventDefault();
	}

	window.addEventListener('contextmenu', handler);
	return () => {
		window.removeEventListener('contextmenu', handler);
	};
}
