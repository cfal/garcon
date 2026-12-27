import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
	clearPendingComposerFocus,
	preserveComposerFocusOnMouseDown,
	restorePendingComposerFocusOnClick,
} from '../preserve-composer-focus.js';

const trackedNavigatorProps = ['vendor', 'userAgent', 'maxTouchPoints'] as const;
const originalNavigatorDescriptors = new Map<string, PropertyDescriptor | undefined>(
	trackedNavigatorProps.map((name) => [
		name,
		Object.getOwnPropertyDescriptor(window.navigator, name),
	]),
);

function setAppleTouchPlatform(vendor: boolean): void {
	Object.defineProperty(window.navigator, 'vendor', {
		value: vendor ? 'Apple Computer, Inc.' : 'Mozilla',
		configurable: true,
	});
	Object.defineProperty(window.navigator, 'maxTouchPoints', {
		value: vendor ? 5 : 0,
		configurable: true,
	});
	Object.defineProperty(window.navigator, 'userAgent', {
		value: vendor
			? 'Mozilla/5.0 (iPad; CPU OS 17_4 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.4 Mobile/15E148 Safari/604.1'
			: 'Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0.0.0 Safari/537.36',
		configurable: true,
	});
}

function resetComposerFocusTestState(): void {
	clearPendingComposerFocus();
	window.dispatchEvent(new Event('blur'));
	vi.useRealTimers();
	vi.unstubAllGlobals();
	vi.restoreAllMocks();
	document.body.innerHTML = '';
}

function restoreAppleTouchPlatform(): void {
	for (const name of trackedNavigatorProps) {
		const descriptor = originalNavigatorDescriptors.get(name);
		if (descriptor) Object.defineProperty(window.navigator, name, descriptor);
		else Reflect.deleteProperty(window.navigator, name);
	}
}

function attachComposerFocusGuard(target: Element): void {
	target.addEventListener('mousedown', (event) => {
		preserveComposerFocusOnMouseDown(event as MouseEvent);
	});
}

function dispatchMouseDownOn(target: Element, touchSource = false): MouseEvent {
	const event = new MouseEvent('mousedown', {
		bubbles: true,
		cancelable: true,
		button: 0,
	});
	if (touchSource) {
		Object.defineProperty(event, 'sourceCapabilities', {
			value: { firesTouchEvents: true },
		});
	}
	target.dispatchEvent(event);
	return event;
}

function setCoarsePointer(matches: boolean): void {
	vi.stubGlobal(
		'matchMedia',
		vi.fn((query: string) => ({
			matches: query === '(pointer: coarse)' ? matches : false,
			media: query,
			onchange: null,
			addListener: vi.fn(),
			removeListener: vi.fn(),
			addEventListener: vi.fn(),
			removeEventListener: vi.fn(),
			dispatchEvent: vi.fn(),
		})),
	);
}

function mountFocusedComposer(): { host: HTMLDivElement; editable: HTMLElement } {
	const host = document.createElement('div');
	host.setAttribute('data-composer-markdown-editor', '');
	const editable = document.createElement('div');
	editable.className = 'ProseMirror';
	editable.tabIndex = 0;
	host.appendChild(editable);
	document.body.appendChild(host);
	editable.focus();
	return { host, editable };
}

function pointerEvent(
	type: 'pointerdown' | 'pointermove' | 'pointerup' | 'pointercancel',
	pointerType: string,
	pointerId: number,
	button = 0,
): Event {
	const Ctor = typeof PointerEvent === 'function' ? PointerEvent : MouseEvent;
	const event = new Ctor(type, { bubbles: true, cancelable: true });
	Object.defineProperty(event, 'pointerType', { value: pointerType });
	Object.defineProperty(event, 'pointerId', { value: pointerId });
	Object.defineProperty(event, 'button', { value: button });
	return event;
}

function trackFocusLosses(target: HTMLElement): string[] {
	const losses: string[] = [];
	target.addEventListener('blur', () => losses.push('blur'));
	target.addEventListener('focusout', () => losses.push('focusout'));
	return losses;
}

function touchEvent(type: 'touchstart' | 'touchend' | 'touchcancel'): Event {
	return new Event(type, { bubbles: true, cancelable: true });
}

function mouseDownOn(target: Element, init: MouseEventInit = {}, touchSource = false): MouseEvent {
	const event = new MouseEvent('mousedown', { button: 0, cancelable: true, ...init });
	if (touchSource) {
		Object.defineProperty(event, 'sourceCapabilities', { value: { firesTouchEvents: true } });
	}
	Object.defineProperty(event, 'currentTarget', { value: target });
	preserveComposerFocusOnMouseDown(event);
	return event;
}

function releaseOnWindow(type: 'mouseup' | 'pointerup', button = 0, pointerId = 1): void {
	const event =
		type === 'pointerup'
			? pointerEvent('pointerup', 'mouse', pointerId, button)
			: new MouseEvent(type, { bubbles: true, cancelable: true, button });
	window.dispatchEvent(event);
}

function mountDraggableRow(): { row: HTMLDivElement; button: HTMLButtonElement } {
	const row = document.createElement('div');
	row.setAttribute('draggable', 'true');
	row.tabIndex = 0;
	const button = document.createElement('button');
	button.type = 'button';
	row.appendChild(button);
	document.body.appendChild(row);
	return { row, button };
}

function mountTextarea(): HTMLTextAreaElement {
	const textarea = document.createElement('textarea');
	textarea.setAttribute('data-composer-plain-input', '');
	document.body.appendChild(textarea);
	textarea.focus();
	return textarea;
}

function dispatchFullTouchTap(target: EventTarget): void {
	target.dispatchEvent(pointerEvent('pointerdown', 'touch', 2));
	target.dispatchEvent(touchEvent('touchstart'));
	target.dispatchEvent(pointerEvent('pointerup', 'touch', 2));
	target.dispatchEvent(touchEvent('touchend'));
}

describe('preserveComposerFocusOnMouseDown', () => {
	beforeEach(() => {
		setAppleTouchPlatform(false);
	});

	afterEach(() => {
		resetComposerFocusTestState();
		restoreAppleTouchPlatform();
	});

	it('prevents mousedown blur on non-draggable coarse-pointer targets when composer is focused', () => {
		setCoarsePointer(true);
		const textarea = mountTextarea();
		const button = document.createElement('button');
		document.body.appendChild(button);

		expect(mouseDownOn(button).defaultPrevented).toBe(true);
		expect(document.activeElement).toBe(textarea);

		const { editable } = mountFocusedComposer();
		expect(mouseDownOn(button).defaultPrevented).toBe(true);
		expect(document.activeElement).toBe(editable);
	});

	it('cancels full WebKit touchstart/touchend and pointer touch taps on draggable targets with zero blur', () => {
		setCoarsePointer(true);
		const { editable } = mountFocusedComposer();
		const { button } = mountDraggableRow();
		const losses = trackFocusLosses(editable);

		button.dispatchEvent(touchEvent('touchstart'));
		button.dispatchEvent(touchEvent('touchend'));
		expect(mouseDownOn(button).defaultPrevented).toBe(true);
		expect(document.activeElement).toBe(editable);
		expect(losses).toEqual([]);

		dispatchFullTouchTap(button);
		expect(mouseDownOn(button).defaultPrevented).toBe(true);
		expect(document.activeElement).toBe(editable);
		expect(losses).toEqual([]);

		restorePendingComposerFocusOnClick();
		window.dispatchEvent(new MouseEvent('click', { bubbles: true }));
		button.focus();
		expect(document.activeElement).toBe(button);
	});

	it('cancels sourceCapabilities touch mousedown after touch ended on draggable targets', () => {
		setCoarsePointer(true);
		const { editable } = mountFocusedComposer();
		const { button } = mountDraggableRow();
		const blurSpy = vi.fn();
		editable.addEventListener('blur', blurSpy);

		dispatchFullTouchTap(button);
		expect(mouseDownOn(button, {}, true).defaultPrevented).toBe(true);
		expect(document.activeElement).toBe(editable);
		expect(blurSpy).not.toHaveBeenCalled();
	});

	it('uses the 1s post-touchend compat window and expires after 1s', () => {
		vi.useFakeTimers();
		setCoarsePointer(true);
		const { editable } = mountFocusedComposer();
		const { button } = mountDraggableRow();

		button.dispatchEvent(touchEvent('touchstart'));
		button.dispatchEvent(touchEvent('touchend'));
		vi.advanceTimersByTime(900);
		expect(mouseDownOn(button).defaultPrevented).toBe(true);
		expect(document.activeElement).toBe(editable);

		vi.advanceTimersByTime(200);
		expect(mouseDownOn(button).defaultPrevented).toBe(false);
		clearPendingComposerFocus();
		expect(document.activeElement).toBe(editable);
	});

	it.each([150, 500, 650, 999])(
		'does not cancel iPadOS drag-lift mousedown %dms after touchstart while finger is still down',
		(delayMs) => {
			vi.useFakeTimers();
			setCoarsePointer(true);
			const { editable } = mountFocusedComposer();
			const { button } = mountDraggableRow();

			window.dispatchEvent(touchEvent('touchstart'));
			window.dispatchEvent(pointerEvent('pointerdown', 'touch', 2));
			vi.advanceTimersByTime(delayMs);

			expect(mouseDownOn(button, {}, true).defaultPrevented).toBe(false);
			expect(document.activeElement).toBe(editable);
			expect(mouseDownOn(button).defaultPrevented).toBe(false);
			expect(document.activeElement).toBe(editable);

			button.focus();
			expect(document.activeElement).toBe(button);
		},
	);

	it.each(['touchcancel', 'touchend'] as const)(
		'never leaks pending focus after an uncancelled drag-lift mousedown terminated by %s',
		(termination) => {
			vi.useFakeTimers();
			setCoarsePointer(true);
			const { editable } = mountFocusedComposer();
			const { button } = mountDraggableRow();
			const keyboardTarget = document.createElement('button');
			document.body.appendChild(keyboardTarget);

			window.dispatchEvent(touchEvent('touchstart'));
			window.dispatchEvent(pointerEvent('pointerdown', 'touch', 2));
			vi.advanceTimersByTime(600);

			expect(mouseDownOn(button, {}, true).defaultPrevented).toBe(false);
			expect(mouseDownOn(button).defaultPrevented).toBe(false);

			if (termination === 'touchcancel') {
				window.dispatchEvent(pointerEvent('pointercancel', 'touch', 2));
				window.dispatchEvent(touchEvent('touchcancel'));
			} else {
				window.dispatchEvent(pointerEvent('pointerup', 'touch', 2));
				window.dispatchEvent(touchEvent('touchend'));
				window.dispatchEvent(
					new MouseEvent('mouseup', { bubbles: true, cancelable: true, button: 0 }),
				);
			}

			keyboardTarget.focus();
			expect(document.activeElement).toBe(keyboardTarget);

			restorePendingComposerFocusOnClick();
			window.dispatchEvent(new MouseEvent('click', { bubbles: true }));
			vi.advanceTimersByTime(5_000);
			restorePendingComposerFocusOnClick();

			expect(document.activeElement).toBe(keyboardTarget);
			expect(document.activeElement).not.toBe(editable);
		},
	);

	it('keeps mousedown uncancelled after mouse pointerdown following touch tap and restores on release', () => {
		setCoarsePointer(true);
		const textarea = mountTextarea();
		const { button } = mountDraggableRow();

		dispatchFullTouchTap(button);
		window.dispatchEvent(pointerEvent('pointerdown', 'mouse', 1));

		expect(mouseDownOn(button).defaultPrevented).toBe(false);
		button.focus();
		expect(document.activeElement).toBe(button);

		releaseOnWindow('mouseup');
		expect(document.activeElement).toBe(textarea);

		restorePendingComposerFocusOnClick();
		expect(document.activeElement).toBe(textarea);
	});

	it('restores on primary pointerup matching originating pointer after hold', () => {
		setCoarsePointer(true);
		const textarea = mountTextarea();
		const { button } = mountDraggableRow();

		window.dispatchEvent(pointerEvent('pointerdown', 'mouse', 1));
		expect(mouseDownOn(button).defaultPrevented).toBe(false);
		button.focus();

		releaseOnWindow('pointerup', 0, 1);
		expect(document.activeElement).toBe(textarea);
	});

	it('never steals focus back during hold on draggable mouse press and restores on click idempotently', () => {
		setCoarsePointer(true);
		const { editable } = mountFocusedComposer();
		const { row, button } = mountDraggableRow();
		const composerFocusIns = vi.fn();
		editable.addEventListener('focusin', composerFocusIns);

		mouseDownOn(button);
		button.focus();
		expect(document.activeElement).toBe(button);
		expect(composerFocusIns).not.toHaveBeenCalled();

		restorePendingComposerFocusOnClick();
		expect(document.activeElement).toBe(editable);
		expect(composerFocusIns).toHaveBeenCalledTimes(1);

		restorePendingComposerFocusOnClick();
		expect(composerFocusIns).toHaveBeenCalledTimes(1);

		button.focus();
		row.focus();
		expect(document.activeElement).toBe(row);
	});

	it.each(['textarea', 'prosemirror'] as const)(
		'mixed mouse-hold then touch tap on another input cancels pending restore (%s composer)',
		(kind) => {
			setCoarsePointer(true);
			const composer = kind === 'textarea' ? mountTextarea() : mountFocusedComposer().editable;
			expect(document.activeElement).toBe(composer);
			const otherInput = document.createElement('input');
			document.body.appendChild(otherInput);
			const { button } = mountDraggableRow();
			button.addEventListener('mousedown', (event) => preserveComposerFocusOnMouseDown(event));

			button.dispatchEvent(pointerEvent('pointerdown', 'mouse', 1, 0));
			const down = new MouseEvent('mousedown', {
				bubbles: true,
				cancelable: true,
				button: 0,
			});
			button.dispatchEvent(down);
			expect(down.defaultPrevented).toBe(false);
			button.focus();
			expect(document.activeElement).toBe(button);

			otherInput.dispatchEvent(pointerEvent('pointerdown', 'touch', 2, 0));
			otherInput.focus();
			expect(document.activeElement).toBe(otherInput);

			otherInput.dispatchEvent(pointerEvent('pointerup', 'touch', 2, 0));
			expect(document.activeElement).toBe(otherInput);

			button.dispatchEvent(pointerEvent('pointerup', 'mouse', 1, 0));
			expect(document.activeElement).toBe(otherInput);

			window.dispatchEvent(
				new MouseEvent('mouseup', { bubbles: true, cancelable: true, button: 0 }),
			);
			expect(document.activeElement).toBe(otherInput);

			restorePendingComposerFocusOnClick();
			window.dispatchEvent(new MouseEvent('click', { bubbles: true }));
			expect(document.activeElement).toBe(otherInput);
		},
	);

	it('ignores mismatched non-touch pointerup and pointercancel for a different pointerId', () => {
		setCoarsePointer(true);
		const textarea = mountTextarea();
		const { button } = mountDraggableRow();

		window.dispatchEvent(pointerEvent('pointerdown', 'mouse', 1, 0));
		expect(mouseDownOn(button).defaultPrevented).toBe(false);
		button.focus();

		window.dispatchEvent(pointerEvent('pointerup', 'mouse', 99, 0));
		expect(document.activeElement).toBe(button);

		window.dispatchEvent(pointerEvent('pointercancel', 'mouse', 99, 0));
		expect(document.activeElement).toBe(button);

		window.dispatchEvent(pointerEvent('pointerup', 'mouse', 1, 0));
		expect(document.activeElement).toBe(textarea);
	});

	it('restores composer focus after a 2,500ms hold and clears cleanly on window blur mid-hold', () => {
		vi.useFakeTimers();
		setCoarsePointer(true);
		const { editable } = mountFocusedComposer();
		const { button } = mountDraggableRow();

		mouseDownOn(button);
		button.focus();
		vi.advanceTimersByTime(2_500);
		expect(document.activeElement).toBe(button);

		releaseOnWindow('mouseup', 0, 1);
		expect(document.activeElement).toBe(editable);

		mouseDownOn(button);
		button.focus();
		expect(document.activeElement).toBe(button);
		window.dispatchEvent(new Event('blur'));

		releaseOnWindow('mouseup', 0, 1);
		restorePendingComposerFocusOnClick();
		window.dispatchEvent(new MouseEvent('click', { bubbles: true }));
		expect(document.activeElement).toBe(button);
	});

	it.each(['dragstart', 'dragend'] as const)(
		'disarms synchronously on %s without restoring focus on subsequent release or click',
		(dragEventType) => {
			setCoarsePointer(true);
			const { editable } = mountFocusedComposer();
			const { row, button } = mountDraggableRow();

			mouseDownOn(button);
			button.focus();
			row.dispatchEvent(new DragEvent(dragEventType, { bubbles: true, cancelable: true }));

			releaseOnWindow('mouseup');
			expect(document.activeElement).toBe(button);

			restorePendingComposerFocusOnClick();
			window.dispatchEvent(new MouseEvent('click', { bubbles: true }));
			expect(document.activeElement).toBe(button);
			expect(editable).not.toBe(document.activeElement);
		},
	);

	it('disarms on matching pointercancel without stealing focus later', () => {
		setCoarsePointer(true);
		const { button } = mountDraggableRow();
		mountTextarea();

		window.dispatchEvent(pointerEvent('pointerdown', 'mouse', 1, 0));
		mouseDownOn(button);
		button.focus();
		window.dispatchEvent(pointerEvent('pointercancel', 'mouse', 1, 0));

		releaseOnWindow('mouseup');
		restorePendingComposerFocusOnClick();
		expect(document.activeElement).toBe(button);
	});

	it('clears pending focus restore when clearPendingComposerFocus is called directly', () => {
		setCoarsePointer(true);
		mountTextarea();
		const { button } = mountDraggableRow();

		mouseDownOn(button);
		clearPendingComposerFocus();
		button.focus();
		releaseOnWindow('mouseup');
		restorePendingComposerFocusOnClick();
		expect(document.activeElement).toBe(button);
	});

	it('never leaks pending focus restore from an aborted release without click into a later keyboard activation', () => {
		vi.useFakeTimers();
		setCoarsePointer(true);
		const textarea = mountTextarea();
		const other = document.createElement('button');
		document.body.appendChild(other);
		textarea.focus();
		const { button } = mountDraggableRow();

		mouseDownOn(button);
		button.focus();
		releaseOnWindow('mouseup');
		expect(document.activeElement).toBe(textarea);

		other.focus();
		vi.advanceTimersByTime(1);
		restorePendingComposerFocusOnClick();
		expect(document.activeElement).toBe(other);

		button.focus();
		restorePendingComposerFocusOnClick();
		expect(document.activeElement).toBe(button);
	});

	it('clears pending focus target cleanly when focus-trap refuses refocus on release', () => {
		setCoarsePointer(true);
		const textarea = mountTextarea();
		const outside = document.createElement('button');
		const trap = document.createElement('button');
		document.body.append(outside, trap);
		const { button } = mountDraggableRow();

		let redirecting = false;
		const onForceTrap = (event: FocusEvent) => {
			if (event.target === textarea && !redirecting) {
				redirecting = true;
				try {
					trap.focus();
				} finally {
					redirecting = false;
				}
			}
		};
		window.addEventListener('focusin', onForceTrap);
		try {
			mouseDownOn(button);
			outside.focus();
			expect(document.activeElement).toBe(outside);

			releaseOnWindow('mouseup');
			expect(document.activeElement).toBe(trap);
		} finally {
			window.removeEventListener('focusin', onForceTrap);
		}

		trap.focus();
		restorePendingComposerFocusOnClick();
		releaseOnWindow('mouseup');
		expect(document.activeElement).toBe(trap);
	});

	it('does nothing on fine-pointer desktops including draggable and non-draggable targets', () => {
		setCoarsePointer(false);
		const textarea = mountTextarea();
		const button = document.createElement('button');
		button.draggable = true;
		const plainButton = document.createElement('button');
		document.body.append(button, plainButton);
		textarea.focus();

		expect(mouseDownOn(button).defaultPrevented).toBe(false);
		expect(mouseDownOn(plainButton).defaultPrevented).toBe(false);
		button.focus();
		expect(document.activeElement).toBe(button);
	});

	it('ignores secondary clicks, modified clicks, and non-composer focus even on draggable targets', () => {
		setCoarsePointer(true);
		const other = document.createElement('input');
		document.body.appendChild(other);
		other.focus();

		expect(mouseDownOn(document.body).defaultPrevented).toBe(false);

		mountTextarea();
		const { button } = mountDraggableRow();

		for (const init of [
			{ button: 2 },
			{ button: 0, ctrlKey: true },
			{ button: 0, metaKey: true },
			{ button: 0, shiftKey: true },
			{ button: 0, altKey: true },
		]) {
			expect(mouseDownOn(button, init).defaultPrevented).toBe(false);
		}

		button.focus();
		restorePendingComposerFocusOnClick();
		expect(document.activeElement).toBe(button);
	});
});

describe('on Apple Touch WebKit', () => {
	beforeEach(() => {
		setCoarsePointer(true);
		setAppleTouchPlatform(true);
	});

	afterEach(() => {
		resetComposerFocusTestState();
		restoreAppleTouchPlatform();
	});

	it('trackpad clicks on draggable row cancel initial mousedown with zero blur/focusout across repeated clicks and leak no focus restore', () => {
		const { editable } = mountFocusedComposer();
		const { button } = mountDraggableRow();
		attachComposerFocusGuard(button);
		const losses = trackFocusLosses(editable);

		for (let click = 0; click < 3; click += 1) {
			button.dispatchEvent(pointerEvent('pointerdown', 'mouse', 1, 0));
			const down = dispatchMouseDownOn(button);
			expect(down.defaultPrevented).toBe(true);
			expect(document.activeElement).toBe(editable);
			button.click();
			button.dispatchEvent(pointerEvent('pointerup', 'mouse', 1, 0));
			expect(document.activeElement).toBe(editable);
			expect(losses).toEqual([]);
		}

		const keyboardTarget = document.createElement('button');
		document.body.appendChild(keyboardTarget);
		keyboardTarget.focus();
		restorePendingComposerFocusOnClick();
		window.dispatchEvent(new MouseEvent('click', { bubbles: true }));
		expect(document.activeElement).toBe(keyboardTarget);
	});

	it('trackpad drag-lift synthetic mousedown after prevented initial mousedown is uncancelled and arms no pending guard', () => {
		const { editable } = mountFocusedComposer();
		const { button } = mountDraggableRow();
		attachComposerFocusGuard(button);

		button.dispatchEvent(pointerEvent('pointerdown', 'mouse', 1, 0));
		const initialDown = dispatchMouseDownOn(button);
		expect(initialDown.defaultPrevented).toBe(true);
		expect(document.activeElement).toBe(editable);

		button.dispatchEvent(pointerEvent('pointermove', 'mouse', 1, 0));
		const liftDown = dispatchMouseDownOn(button);
		expect(liftDown.defaultPrevented).toBe(false);

		const keyboardTarget = document.createElement('button');
		document.body.appendChild(keyboardTarget);
		keyboardTarget.focus();
		restorePendingComposerFocusOnClick();
		expect(document.activeElement).toBe(keyboardTarget);

		button.dispatchEvent(pointerEvent('pointerup', 'mouse', 1, 0));
		window.dispatchEvent(new MouseEvent('mouseup', { bubbles: true, cancelable: true, button: 0 }));
		window.dispatchEvent(new MouseEvent('click', { bubbles: true }));
		expect(document.activeElement).toBe(keyboardTarget);
	});

	it('does not misclassify synthetic mousedown on draggable after unrelated mousedown or release as initial', () => {
		const { editable } = mountFocusedComposer();
		const { button } = mountDraggableRow();
		attachComposerFocusGuard(button);
		const unrelated = document.createElement('div');
		document.body.appendChild(unrelated);

		unrelated.dispatchEvent(pointerEvent('pointerdown', 'mouse', 1, 0));
		dispatchMouseDownOn(unrelated);
		button.dispatchEvent(pointerEvent('pointermove', 'mouse', 1, 0));
		const syntheticAfterUnrelated = dispatchMouseDownOn(button);
		expect(syntheticAfterUnrelated.defaultPrevented).toBe(false);
		button.dispatchEvent(pointerEvent('pointerup', 'mouse', 1, 0));

		unrelated.dispatchEvent(pointerEvent('pointerdown', 'mouse', 2, 0));
		unrelated.dispatchEvent(pointerEvent('pointerup', 'mouse', 2, 0));
		const syntheticAfterRelease = dispatchMouseDownOn(button);
		expect(syntheticAfterRelease.defaultPrevented).toBe(false);

		button.focus();
		expect(document.activeElement).toBe(button);
		restorePendingComposerFocusOnClick();
		expect(document.activeElement).not.toBe(editable);
	});

	it('Apple Pencil taps without and with touch events cancel mousedown with zero blur on vendor platform', () => {
		const { editable } = mountFocusedComposer();
		const { button } = mountDraggableRow();
		attachComposerFocusGuard(button);
		const losses = trackFocusLosses(editable);

		button.dispatchEvent(pointerEvent('pointerdown', 'pen', 5, 0));
		button.dispatchEvent(pointerEvent('pointerup', 'pen', 5, 0));
		expect(dispatchMouseDownOn(button).defaultPrevented).toBe(true);
		expect(document.activeElement).toBe(editable);

		button.dispatchEvent(touchEvent('touchstart'));
		button.dispatchEvent(pointerEvent('pointerdown', 'pen', 6, 0));
		button.dispatchEvent(touchEvent('touchend'));
		button.dispatchEvent(pointerEvent('pointerup', 'pen', 6, 0));
		expect(dispatchMouseDownOn(button).defaultPrevented).toBe(true);
		expect(document.activeElement).toBe(editable);
		expect(losses).toEqual([]);
	});

	it.each(['pen-pointercancel', 'touchcancel', 'pen-pointerup'] as const)(
		'Apple Pencil drag-lift (even after synthetic pointerdown(mouse)) is uncancelled and never leaks focus after %s',
		(termination) => {
			vi.useFakeTimers();
			const { editable } = mountFocusedComposer();
			const { button } = mountDraggableRow();
			attachComposerFocusGuard(button);

			button.dispatchEvent(touchEvent('touchstart'));
			button.dispatchEvent(pointerEvent('pointerdown', 'pen', 5, 0));
			vi.advanceTimersByTime(600);
			const penLiftDown = dispatchMouseDownOn(button);
			expect(penLiftDown.defaultPrevented).toBe(false);

			button.dispatchEvent(pointerEvent('pointerdown', 'mouse', 1, 0));
			const afterSyntheticMouseDown = dispatchMouseDownOn(button);
			expect(afterSyntheticMouseDown.defaultPrevented).toBe(false);

			if (termination === 'pen-pointercancel') {
				button.dispatchEvent(pointerEvent('pointercancel', 'pen', 5, 0));
			} else if (termination === 'touchcancel') {
				button.dispatchEvent(touchEvent('touchcancel'));
			} else {
				button.dispatchEvent(pointerEvent('pointerup', 'pen', 5, 0));
			}

			const keyboardTarget = document.createElement('button');
			document.body.appendChild(keyboardTarget);
			keyboardTarget.focus();
			restorePendingComposerFocusOnClick();
			window.dispatchEvent(new MouseEvent('click', { bubbles: true }));
			vi.advanceTimersByTime(2_000);
			restorePendingComposerFocusOnClick();

			expect(document.activeElement).toBe(keyboardTarget);
			expect(document.activeElement).not.toBe(editable);
		},
	);

	it('touch tap and touch drag-lift behave identically on Apple Touch WebKit without focus leaks', () => {
		vi.useFakeTimers();
		const { editable } = mountFocusedComposer();
		const { button } = mountDraggableRow();
		attachComposerFocusGuard(button);
		const losses = trackFocusLosses(editable);

		button.dispatchEvent(touchEvent('touchstart'));
		button.dispatchEvent(touchEvent('touchend'));
		expect(dispatchMouseDownOn(button).defaultPrevented).toBe(true);
		expect(document.activeElement).toBe(editable);
		expect(losses).toEqual([]);

		button.dispatchEvent(touchEvent('touchstart'));
		button.dispatchEvent(pointerEvent('pointerdown', 'touch', 2, 0));
		vi.advanceTimersByTime(600);
		expect(dispatchMouseDownOn(button).defaultPrevented).toBe(false);
		expect(dispatchMouseDownOn(button).defaultPrevented).toBe(false);

		button.dispatchEvent(pointerEvent('pointerup', 'touch', 2, 0));
		button.dispatchEvent(touchEvent('touchend'));
		const keyboardTarget = document.createElement('button');
		document.body.appendChild(keyboardTarget);
		keyboardTarget.focus();
		restorePendingComposerFocusOnClick();
		expect(document.activeElement).toBe(keyboardTarget);
	});

	it('does not arm initial trackpad mousedown on non-primary button:2 pointerdown so synthetic mousedown(0) stays uncancelled', () => {
		const { editable } = mountFocusedComposer();
		expect(document.activeElement).toBe(editable);
		const { button } = mountDraggableRow();
		attachComposerFocusGuard(button);

		button.dispatchEvent(pointerEvent('pointerdown', 'mouse', 1, 2));
		const syntheticAfterSecondary = dispatchMouseDownOn(button);
		expect(syntheticAfterSecondary.defaultPrevented).toBe(false);
		button.dispatchEvent(pointerEvent('pointerup', 'mouse', 1, 2));

		const rightDown = new MouseEvent('mousedown', { bubbles: true, cancelable: true, button: 2 });
		button.dispatchEvent(rightDown);
		button.dispatchEvent(pointerEvent('pointerup', 'mouse', 1, 2));
		const syntheticAfterRightMouseDown = dispatchMouseDownOn(button);
		expect(syntheticAfterRightMouseDown.defaultPrevented).toBe(false);

		button.focus();
		expect(document.activeElement).toBe(button);
		restorePendingComposerFocusOnClick();
		expect(document.activeElement).toBe(button);
		expect(document.activeElement).not.toBe(editable);
	});

	it('Apple Pencil drag completing via dragstart and dragend followed by trackpad click cancels mousedown with zero blur', () => {
		const { editable } = mountFocusedComposer();
		const { button } = mountDraggableRow();
		attachComposerFocusGuard(button);
		const losses = trackFocusLosses(editable);

		button.dispatchEvent(pointerEvent('pointerdown', 'pen', 5, 0));
		button.dispatchEvent(new DragEvent('dragstart', { bubbles: true, cancelable: true }));
		button.dispatchEvent(new DragEvent('dragend', { bubbles: true, cancelable: true }));

		button.dispatchEvent(pointerEvent('pointerdown', 'mouse', 1, 0));
		expect(dispatchMouseDownOn(button).defaultPrevented).toBe(true);
		expect(document.activeElement).toBe(editable);
		expect(losses).toEqual([]);
	});

	it('orphaned Apple Pencil press self-heals on mouse pointerup and cancels subsequent trackpad click', () => {
		const { editable } = mountFocusedComposer();
		const { button } = mountDraggableRow();
		attachComposerFocusGuard(button);
		const losses = trackFocusLosses(editable);

		button.dispatchEvent(pointerEvent('pointerdown', 'pen', 5, 0));
		button.dispatchEvent(pointerEvent('pointerdown', 'mouse', 1, 0));
		button.dispatchEvent(pointerEvent('pointerup', 'mouse', 1, 0));

		button.dispatchEvent(pointerEvent('pointerdown', 'mouse', 1, 0));
		expect(dispatchMouseDownOn(button).defaultPrevented).toBe(true);
		expect(document.activeElement).toBe(editable);
		expect(losses).toEqual([]);
	});

	it('WebKit pointerdown(pen) before touchstart then pointerup(pen) without touchend cancels compat mousedown', () => {
		const { editable } = mountFocusedComposer();
		const { button } = mountDraggableRow();
		attachComposerFocusGuard(button);
		const losses = trackFocusLosses(editable);

		button.dispatchEvent(pointerEvent('pointerdown', 'pen', 5, 0));
		button.dispatchEvent(touchEvent('touchstart'));
		button.dispatchEvent(pointerEvent('pointerup', 'pen', 5, 0));

		expect(dispatchMouseDownOn(button).defaultPrevented).toBe(true);
		expect(document.activeElement).toBe(editable);
		expect(losses).toEqual([]);
	});

	it('pointerdown(pen) -> touchstart -> pointercancel(pen) without touchcancel clears touchActive so sourceCapabilities mousedown is cancelled', () => {
		const { editable } = mountFocusedComposer();
		const { button } = mountDraggableRow();
		attachComposerFocusGuard(button);
		const losses = trackFocusLosses(editable);

		button.dispatchEvent(pointerEvent('pointerdown', 'pen', 5, 0));
		button.dispatchEvent(touchEvent('touchstart'));
		button.dispatchEvent(pointerEvent('pointercancel', 'pen', 5, 0));

		const down = dispatchMouseDownOn(button, true);
		expect(down.defaultPrevented).toBe(true);
		expect(document.activeElement).toBe(editable);
		expect(losses).toEqual([]);
	});

	it('touchstart -> dragstart -> dragend without touchend clears touchActive so sourceCapabilities mousedown is cancelled', () => {
		const { editable } = mountFocusedComposer();
		const { button } = mountDraggableRow();
		attachComposerFocusGuard(button);
		const losses = trackFocusLosses(editable);

		button.dispatchEvent(touchEvent('touchstart'));
		button.dispatchEvent(new DragEvent('dragstart', { bubbles: true, cancelable: true }));
		button.dispatchEvent(new DragEvent('dragend', { bubbles: true, cancelable: true }));

		const down = dispatchMouseDownOn(button, true);
		expect(down.defaultPrevented).toBe(true);
		expect(document.activeElement).toBe(editable);
		expect(losses).toEqual([]);
	});
});
