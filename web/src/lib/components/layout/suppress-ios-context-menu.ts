import { hasNativeKeyboardHost, setNativePointerPolicy, suppressNativeContextMenu, type NativePointerRect } from '$lib/native/native-keyboard.js';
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

const PRIMARY_SELECTOR = [ACTIVE_EDITABLE_SELECTOR, 'select', '.xterm', POINTER_FOCUS_OWNER_SELECTOR].join(', ');
const MEDIA_SELECTOR = 'a[href], img';
const PASSTHROUGH_SELECTOR = [PRIMARY_SELECTOR, MEDIA_SELECTOR].join(', ');
const RECT_LIMIT = 64;

function exposed(rect: NativePointerRect, visible: (hit: Element) => boolean): boolean {
	if (typeof document.elementFromPoint !== 'function') return true;
	const probe = (x: number, y: number) => {
		const hit = document.elementFromPoint(x, y);
		return hit !== null && visible(hit);
	};
	const { x, y, width, height } = rect;
	if (probe(x + width / 2, y + height / 2)) return true;
	if (width < 24 || height < 24) return false;
	const right = x + width - 4;
	const bottom = y + height - 4;
	return probe(x + 4, y + 4) || probe(right, y + 4) || probe(x + 4, bottom) || probe(right, bottom);
}

function createPointerClipper() {
	const viewport = { left: 0, top: 0, right: window.innerWidth, bottom: window.innerHeight };
	const clips = new Map<Element, typeof viewport>();
	function clipFor(element: Element | null): typeof viewport {
		if (!element) return viewport;
		const cached = clips.get(element);
		if (cached) return cached;
		const parent = clipFor(element.parentElement);
		const style = getComputedStyle(element);
		const clipX = (style.overflowX || style.overflow || 'visible') !== 'visible';
		const clipY = (style.overflowY || style.overflow || 'visible') !== 'visible';
		let clip = parent;
		if (clipX || clipY) {
			const bounds = element.getBoundingClientRect();
			clip = {
				left: clipX ? Math.max(parent.left, bounds.left) : parent.left,
				right: clipX ? Math.min(parent.right, bounds.right) : parent.right,
				top: clipY ? Math.max(parent.top, bounds.top) : parent.top,
				bottom: clipY ? Math.min(parent.bottom, bounds.bottom) : parent.bottom,
			};
		}
		clips.set(element, clip);
		return clip;
	}

	return (rect: DOMRect, ancestor: Element | null): NativePointerRect | null => {
		const clip = clipFor(ancestor);
		const x = Math.max(clip.left, rect.left);
		const y = Math.max(clip.top, rect.top);
		const width = Math.min(clip.right, rect.right) - x;
		const height = Math.min(clip.bottom, rect.bottom) - y;
		return width > 0 && height > 0 ? { x, y, width, height } : null;
	};
}

function publishPointerPolicy(): NativePointerRect[] {
	const rects: NativePointerRect[] = [];
	const clip = createPointerClipper();
	function add(rect: DOMRect, ancestor: Element | null, visible: (hit: Element) => boolean) {
		const candidate = clip(rect, ancestor);
		if (candidate && exposed(candidate, visible)) rects.push(candidate);
	}

	function surface(element: Element) {
		if (element.matches('input[type="hidden"]') || element.closest('[hidden], [inert]')) return;
		const style = getComputedStyle(element);
		if (style.display === 'none' || style.visibility === 'hidden' || style.opacity === '0') return;
		const bounds = element.matches('a[href]') ? element.getClientRects() : [element.getBoundingClientRect()];
		for (const rect of bounds) {
			if (rects.length >= RECT_LIMIT) break;
			add(rect, element.parentElement, hit => element.contains(hit));
		}
	}

	const focused = document.activeElement?.closest(PRIMARY_SELECTOR);
	if (focused) surface(focused);
	for (const element of document.querySelectorAll(PRIMARY_SELECTOR)) {
		if (rects.length >= RECT_LIMIT) break;
		if (element !== focused) surface(element);
	}
	const selection = window.getSelection();
	if (selection && !selection.isCollapsed) {
		for (let i = 0; i < selection.rangeCount && rects.length < RECT_LIMIT; i++) {
			const range = selection.getRangeAt(i);
			const owner = targetElement(range.commonAncestorContainer);
			if (!owner || owner.closest('[hidden], [inert]')) continue;
			for (const rect of range.getClientRects()) {
				if (rects.length >= RECT_LIMIT) break;
				add(rect, owner, hit => range.intersectsNode(hit));
			}
		}
	}
	if (rects.length < RECT_LIMIT) {
		for (const element of document.querySelectorAll(MEDIA_SELECTOR)) {
			if (rects.length >= RECT_LIMIT) break;
			if (!element.matches(PRIMARY_SELECTOR)) surface(element);
		}
	}
	setNativePointerPolicy(rects);
	return rects;
}

function containsRect(container: NativePointerRect, rect: NativePointerRect): boolean {
	return rect.x >= container.x && rect.y >= container.y &&
		rect.x + rect.width <= container.x + container.width &&
		rect.y + rect.height <= container.y + container.height;
}

function bindPointerPolicy() {
	const controller = new AbortController();
	const { signal } = controller;
	const scrolled = new Set<Element>();
	let published: readonly NativePointerRect[] | null = null;
	let frame: number | undefined;
	let timer: ReturnType<typeof setTimeout> | undefined;
	const schedule = () => {
		if (frame !== undefined || signal.aborted) return;
		frame = requestAnimationFrame(() => {
			frame = undefined;
			clearTimeout(timer);
			timer = undefined;
			scrolled.clear();
			published = publishPointerPolicy();
		});
	};
	const settle = () => {
		clearTimeout(timer);
		timer = undefined;
		schedule();
	};
	const capture = { capture: true, passive: true, signal };
	for (const event of ['focusin', 'focusout', 'selectionchange', 'input', 'pointerup']) {
		document.addEventListener(event, schedule, capture);
	}
	document.addEventListener('pointerover', event => {
		if (targetElement(event.target)?.closest(PASSTHROUGH_SELECTOR) ||
			targetElement(event.relatedTarget)?.closest(PASSTHROUGH_SELECTOR)) schedule();
	}, capture);
	const throttle = () => {
		if (frame === undefined && timer === undefined) timer = setTimeout(settle, 250);
	};
	window.addEventListener('scroll', ({ target }) => {
		if (!(target instanceof Element) || target === document.documentElement || target === document.body) {
			scrolled.clear();
			published = null;
			setNativePointerPolicy(null);
		} else if (published && !scrolled.has(target)) {
			scrolled.add(target);
			const clip = createPointerClipper();
			let scrollRects: NativePointerRect[] = [];
			for (const element of scrolled) {
				const rect = clip(element.getBoundingClientRect(), element.parentElement);
				if (!rect || scrollRects.some(container => containsRect(container, rect))) continue;
				scrollRects = scrollRects.filter(existing => !containsRect(rect, existing));
				scrollRects.push(rect);
			}
			const remaining = published.filter(rect => !scrollRects.some(container => containsRect(container, rect)));
			setNativePointerPolicy(scrollRects.length + remaining.length > RECT_LIMIT ? null : [...scrollRects, ...remaining]);
		}
		throttle();
	}, capture);
	window.addEventListener('scrollend', settle, capture);
	window.addEventListener('resize', schedule, { signal });
	const observer = new MutationObserver(throttle);
	observer.observe(document.body, {
		childList: true, subtree: true, attributes: true,
		attributeFilter: ['hidden', 'inert', 'open', 'class', 'style', 'contenteditable'],
	});
	schedule();
	return () => {
		controller.abort();
		observer.disconnect();
		clearTimeout(timer);
		if (frame !== undefined) cancelAnimationFrame(frame);
		scrolled.clear();
		published = null;
		setNativePointerPolicy(null);
	};
}

export function bindIosContextMenuSuppression(override?: boolean): (() => void) | undefined {
	if (typeof window === 'undefined') return undefined;
	const native = hasNativeKeyboardHost();
	if (!(override ?? (native || isIosWebKit()))) return undefined;
	const disposePolicy = native ? bindPointerPolicy() : undefined;

	function handlePointerDown(event: PointerEvent): void {
		if (!isSecondaryPointerDown(event)) return;
		const target = targetElement(event.target);
		if (target?.closest(POINTER_FOCUS_OWNER_SELECTOR)) {
			if (native) suppressNativeContextMenu();
			return;
		}
		if (target?.closest(NATIVE_CONTEXT_MENU_SELECTOR)) return;
		if (isComboboxOptionForFocusedInput(target)) return;
		if (native && !hasSelectionAtTarget(event.target)) suppressNativeContextMenu();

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
		disposePolicy?.();
		window.removeEventListener('pointerdown', handlePointerDown, true);
		window.removeEventListener('contextmenu', handleContextMenu);
	};
}
