import { isIosWebKit } from '$lib/layout/apple-touch-webkit.js';

const ACTIVE_EDITABLE_SELECTOR =
	'input, textarea, [contenteditable]:not([contenteditable="false"]), .cm-content';
const NATIVE_CONTEXT_MENU_SELECTOR = [
	ACTIVE_EDITABLE_SELECTOR,
	'select',
	'a[href]',
	'img',
	'.xterm',
].join(', ');
const FOCUS_PRESERVING_OPTION_SELECTOR = '[role="listbox"], [role="option"]';
const POINTER_FOCUS_OWNER_SELECTOR = '[data-owns-pointer-focus]';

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

function isSecondaryPointerDown(event: PointerEvent): boolean {
	return event.button === 2 || (event.button === 0 && event.ctrlKey);
}

function isSelectionInsideEditable(selection: Selection): boolean {
	return Boolean(
		targetElement(selection.anchorNode)?.closest(ACTIVE_EDITABLE_SELECTOR) ||
		targetElement(selection.focusNode)?.closest(ACTIVE_EDITABLE_SELECTOR),
	);
}

function isComboboxOptionForFocusedInput(target: Element | null): boolean {
	return (
		Boolean(target?.closest(FOCUS_PRESERVING_OPTION_SELECTOR)) &&
		document.activeElement instanceof HTMLElement &&
		Boolean(document.activeElement.closest('input, textarea'))
	);
}

function activeEditableElement(): HTMLElement | null {
	const active = document.activeElement;
	return active instanceof HTMLElement && active.closest(ACTIVE_EDITABLE_SELECTOR) ? active : null;
}

function clearSelectionAndBlurEditable(): void {
	activeEditableElement()?.blur();
	const selection = window.getSelection();
	if (selection && selection.rangeCount > 0) selection.removeAllRanges();
}

function hasSelectionToClearOnPointerDown(
	selection: Selection | null,
	activeEditable: boolean,
): boolean {
	if (!selection) return activeEditable;
	if (selection.isCollapsed) return activeEditable || selection.rangeCount > 0;
	return selection.rangeCount > 0 && isSelectionInsideEditable(selection);
}

export function bindIosContextMenuSuppression(override?: boolean): (() => void) | undefined {
	if (typeof window === 'undefined') return undefined;
	if (!(override ?? isIosWebKit())) return undefined;

	function handlePointerDown(event: PointerEvent): void {
		if (!isSecondaryPointerDown(event)) return;
		const target = targetElement(event.target);
		if (target?.closest(NATIVE_CONTEXT_MENU_SELECTOR)) return;
		if (target?.closest(POINTER_FOCUS_OWNER_SELECTOR)) return;
		if (isComboboxOptionForFocusedInput(target)) return;

		const selection = window.getSelection();
		if (hasSelectionToClearOnPointerDown(selection, activeEditableElement() !== null)) {
			clearSelectionAndBlurEditable();
		}
	}

	function handleContextMenu(event: MouseEvent): void {
		const target = targetElement(event.target);
		if (target?.closest(NATIVE_CONTEXT_MENU_SELECTOR)) return;
		const ownsPointerFocus = Boolean(target?.closest(POINTER_FOCUS_OWNER_SELECTOR));
		if (!ownsPointerFocus && !event.defaultPrevented && hasSelectionAtTarget(event.target)) {
			return;
		}
		const preservesComboboxFocus = isComboboxOptionForFocusedInput(target);
		if (!ownsPointerFocus && !preservesComboboxFocus) clearSelectionAndBlurEditable();
		if (!event.defaultPrevented) event.preventDefault();
	}

	window.addEventListener('pointerdown', handlePointerDown, true);
	window.addEventListener('contextmenu', handleContextMenu);
	return () => {
		window.removeEventListener('pointerdown', handlePointerDown, true);
		window.removeEventListener('contextmenu', handleContextMenu);
	};
}
