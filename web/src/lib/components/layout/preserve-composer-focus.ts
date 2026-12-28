import { isAppleTouchWebKit, isIosWebKit } from '$lib/layout/apple-touch-webkit.js';

const COMPOSER_INPUT_SELECTOR = '[data-composer-plain-input], [data-composer-markdown-editor]';
const COARSE_PRIMARY_POINTER_QUERY = '(pointer: coarse)';
const TOUCH_COMPAT_WINDOW_MS = 1_000;

let pendingComposerFocusTarget: HTMLElement | null = null;
let disarmDraggableFocusGuard: (() => void) | null = null;
let directContact: 'touch' | 'pen' | null = null;
let lastTouchEndAt = 0;
let lastPrimaryMousePointerId: number | null = null;
let initialMouseDown: MouseEvent | null = null;

function isAppleTouchPlatform(): boolean {
	if (isAppleTouchWebKit()) return true;
	return (
		isIosWebKit() && typeof navigator !== 'undefined' && /Apple Computer/.test(navigator.vendor)
	);
}

function directContactOf(event: PointerEvent): 'touch' | 'pen' | null {
	if (event.pointerType === 'touch') return 'touch';
	if (event.pointerType === 'pen' && isAppleTouchPlatform()) return 'pen';
	return null;
}

function endDirectContact(endedAt: number | null): void {
	directContact = null;
	if (endedAt !== null) lastTouchEndAt = endedAt;
	initialMouseDown = null;
}

function onWindowTouchStart(): void {
	if (directContact !== 'pen') directContact = 'touch';
	lastTouchEndAt = 0;
	lastPrimaryMousePointerId = null;
	initialMouseDown = null;
	if (disarmDraggableFocusGuard !== null) clearPendingComposerFocus();
}

function onWindowTouchEnd(): void {
	endDirectContact(Date.now());
}

function onWindowTouchCancel(): void {
	endDirectContact(0);
}

function onWindowPointerDown(event: PointerEvent): void {
	if (disarmDraggableFocusGuard !== null) clearPendingComposerFocus();
	lastTouchEndAt = 0;
	initialMouseDown = null;
	const contact = directContactOf(event);
	if (contact !== null) {
		directContact = contact;
		lastPrimaryMousePointerId = null;
		return;
	}
	if (directContact === 'pen' && event.pointerType === 'mouse' && isAppleTouchPlatform()) {
		return;
	}
	directContact = null;
	lastPrimaryMousePointerId = event.button === 0 ? event.pointerId : null;
}

function onWindowMouseDownCapture(event: MouseEvent): void {
	if (initialMouseDown !== null || event.button !== 0 || lastPrimaryMousePointerId === null) return;
	initialMouseDown = event;
}

function onWindowPointerUp(event: PointerEvent): void {
	if (directContactOf(event) !== null) {
		endDirectContact(Date.now());
		return;
	}
	directContact = null;
	if (event.pointerId === lastPrimaryMousePointerId) initialMouseDown = null;
}

function onWindowPointerUpBubble(event: PointerEvent): void {
	if (event.pointerId === lastPrimaryMousePointerId) lastPrimaryMousePointerId = null;
}

function onWindowPointerCancel(event: PointerEvent): void {
	if (directContactOf(event) !== null) {
		endDirectContact(0);
		return;
	}
	if (event.pointerId === lastPrimaryMousePointerId) {
		lastPrimaryMousePointerId = null;
		initialMouseDown = null;
	}
}

function onWindowDragReset(): void {
	endDirectContact(null);
}

function onWindowBlur(): void {
	endDirectContact(0);
	lastPrimaryMousePointerId = null;
	clearPendingComposerFocus();
}

if (typeof window !== 'undefined') {
	const passiveCapture = { capture: true, passive: true } as const;
	const passiveBubble = { capture: false, passive: true } as const;
	window.addEventListener('touchstart', onWindowTouchStart, passiveCapture);
	window.addEventListener('touchend', onWindowTouchEnd, passiveCapture);
	window.addEventListener('touchcancel', onWindowTouchCancel, passiveCapture);
	window.addEventListener('pointerdown', onWindowPointerDown, passiveCapture);
	window.addEventListener('mousedown', onWindowMouseDownCapture, passiveCapture);
	window.addEventListener('pointerup', onWindowPointerUp, passiveCapture);
	window.addEventListener('pointerup', onWindowPointerUpBubble, passiveBubble);
	window.addEventListener('pointercancel', onWindowPointerCancel, passiveCapture);
	window.addEventListener('dragstart', onWindowDragReset, passiveCapture);
	window.addEventListener('dragend', onWindowDragReset, passiveCapture);
	window.addEventListener('blur', onWindowBlur, false);
}

function isCoarsePrimaryPointer(): boolean {
	return (
		typeof window !== 'undefined' &&
		typeof window.matchMedia === 'function' &&
		window.matchMedia(COARSE_PRIMARY_POINTER_QUERY).matches
	);
}

function isTouchSynthesizedMouseDown(event: MouseEvent): boolean {
	if (directContact !== null) return false;
	const sourceCapabilities = (
		event as MouseEvent & {
			sourceCapabilities?: { firesTouchEvents?: boolean };
		}
	).sourceCapabilities;
	if (sourceCapabilities?.firesTouchEvents === true) return true;
	const elapsed = Date.now() - lastTouchEndAt;
	return lastTouchEndAt > 0 && elapsed >= 0 && elapsed <= TOUCH_COMPAT_WINDOW_MS;
}

function isInitialPrimaryMouseDown(event: MouseEvent): boolean {
	return initialMouseDown === event && lastPrimaryMousePointerId !== null;
}

function isDraggableTarget(target: EventTarget | null): boolean {
	if (!(target instanceof Element)) return false;
	return (
		(target instanceof HTMLElement && target.draggable) ||
		Boolean(target.closest('[draggable="true"]'))
	);
}

function canHoldComposerFocus(composer: HTMLElement): boolean {
	return (
		composer.isConnected && !composer.closest('[hidden], [inert]') && !composer.matches(':disabled')
	);
}

export function clearPendingComposerFocus(): void {
	pendingComposerFocusTarget = null;
	disarmDraggableFocusGuard?.();
}

function armDraggablePendingFocusCleanup(expectedPointerId: number | null): void {
	disarmDraggableFocusGuard?.();

	let postReleaseTimeout: ReturnType<typeof setTimeout> | null = null;

	function disarmCaptureListeners(): void {
		window.removeEventListener('dragstart', onClearGuard, true);
		window.removeEventListener('dragend', onClearGuard, true);
		window.removeEventListener('pointercancel', onPointerCancel, true);
		window.removeEventListener('pointerup', onPointerUp, true);
		window.removeEventListener('mouseup', onMouseUp, true);
	}

	function disarmGuard(): void {
		disarmCaptureListeners();
		window.removeEventListener('click', onClick, false);
		if (postReleaseTimeout !== null) clearTimeout(postReleaseTimeout);
		postReleaseTimeout = null;
		if (disarmDraggableFocusGuard === disarmGuard) disarmDraggableFocusGuard = null;
	}

	function handlePrimaryRelease(): void {
		disarmCaptureListeners();
		const target = pendingComposerFocusTarget;
		if (target && canHoldComposerFocus(target) && document.activeElement !== target) {
			target.focus({ preventScroll: true });
			if (document.activeElement !== target) {
				clearPendingComposerFocus();
				return;
			}
		}
		if (postReleaseTimeout === null) {
			postReleaseTimeout = setTimeout(() => {
				clearPendingComposerFocus();
			}, 0);
		}
	}

	function onClearGuard(): void {
		clearPendingComposerFocus();
	}

	function onPointerUp(event: PointerEvent): void {
		if (
			event.pointerType === 'touch' ||
			event.button !== 0 ||
			(expectedPointerId !== null && event.pointerId !== expectedPointerId)
		) {
			return;
		}
		handlePrimaryRelease();
	}

	function onMouseUp(event: MouseEvent): void {
		if (event.button !== 0 || isTouchSynthesizedMouseDown(event)) return;
		handlePrimaryRelease();
	}

	function onPointerCancel(event: PointerEvent): void {
		if (event.pointerType === 'touch') return;
		if (expectedPointerId !== null && event.pointerId !== expectedPointerId) return;
		clearPendingComposerFocus();
	}

	function onClick(): void {
		clearPendingComposerFocus();
	}

	disarmDraggableFocusGuard = disarmGuard;
	window.addEventListener('dragstart', onClearGuard, true);
	window.addEventListener('dragend', onClearGuard, true);
	window.addEventListener('pointercancel', onPointerCancel, true);
	window.addEventListener('pointerup', onPointerUp, true);
	window.addEventListener('mouseup', onMouseUp, true);
	window.addEventListener('click', onClick, false);
}

export function preserveComposerFocusOnMouseDown(event: MouseEvent): void {
	clearPendingComposerFocus();
	if (event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) {
		return;
	}
	if (!isCoarsePrimaryPointer()) return;
	const active = document.activeElement;
	if (!(active instanceof HTMLElement) || !active.closest(COMPOSER_INPUT_SELECTOR)) {
		return;
	}
	if (isDraggableTarget(event.currentTarget)) {
		if (directContact !== null) return;
		if (isAppleTouchPlatform()) {
			if (isInitialPrimaryMouseDown(event)) {
				event.preventDefault();
				return;
			}
			if (!isTouchSynthesizedMouseDown(event)) return;
		} else if (!isTouchSynthesizedMouseDown(event)) {
			pendingComposerFocusTarget = active;
			armDraggablePendingFocusCleanup(lastPrimaryMousePointerId);
			return;
		}
	}
	event.preventDefault();
}

export function restorePendingComposerFocusOnClick(): void {
	const target = pendingComposerFocusTarget;
	pendingComposerFocusTarget = null;
	if (!target || !isCoarsePrimaryPointer()) return;
	if (!canHoldComposerFocus(target)) return;
	if (document.activeElement !== target) {
		target.focus({ preventScroll: true });
	}
}
