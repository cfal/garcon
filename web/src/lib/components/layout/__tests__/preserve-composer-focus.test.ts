import { afterEach, describe, expect, it, vi } from 'vitest';
import {
	clearPendingComposerFocus,
	preserveComposerFocusOnMouseDown,
	restorePendingComposerFocusOnClick,
} from '../preserve-composer-focus.js';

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

describe('preserveComposerFocusOnMouseDown', () => {
	afterEach(() => {
		clearPendingComposerFocus();
		vi.unstubAllGlobals();
		document.body.innerHTML = '';
	});

	it('prevents mousedown blur on non-draggable coarse-pointer targets when plain composer textarea is focused', () => {
		setCoarsePointer(true);
		const textarea = document.createElement('textarea');
		textarea.setAttribute('data-composer-plain-input', '');
		const button = document.createElement('button');
		document.body.append(textarea, button);
		textarea.focus();

		const event = new MouseEvent('mousedown', { button: 0, cancelable: true });
		Object.defineProperty(event, 'currentTarget', { value: button });
		preserveComposerFocusOnMouseDown(event);
		expect(event.defaultPrevented).toBe(true);
	});

	it('does not cancel mousedown on draggable coarse-pointer targets and restores composer focus on click', () => {
		setCoarsePointer(true);
		const textarea = document.createElement('textarea');
		textarea.setAttribute('data-composer-plain-input', '');
		const button = document.createElement('button');
		button.draggable = true;
		document.body.append(textarea, button);
		textarea.focus();

		const event = new MouseEvent('mousedown', { button: 0, cancelable: true });
		Object.defineProperty(event, 'currentTarget', { value: button });
		preserveComposerFocusOnMouseDown(event);
		expect(event.defaultPrevented).toBe(false);

		button.focus();
		expect(document.activeElement).toBe(button);
		restorePendingComposerFocusOnClick();
		expect(document.activeElement).toBe(textarea);
	});

	it('does not cancel mousedown on a plain button inside a draggable row wrapper and restores focus on click', () => {
		setCoarsePointer(true);
		const textarea = document.createElement('textarea');
		textarea.setAttribute('data-composer-plain-input', '');
		const row = document.createElement('div');
		row.setAttribute('draggable', 'true');
		const button = document.createElement('button');
		row.appendChild(button);
		document.body.append(textarea, row);
		textarea.focus();

		const event = new MouseEvent('mousedown', { button: 0, cancelable: true });
		Object.defineProperty(event, 'currentTarget', { value: button });
		preserveComposerFocusOnMouseDown(event);
		expect(event.defaultPrevented).toBe(false);

		button.focus();
		expect(document.activeElement).toBe(button);
		restorePendingComposerFocusOnClick();
		expect(document.activeElement).toBe(textarea);
	});

	it('clears pending focus restore when a drag starts', () => {
		setCoarsePointer(true);
		const textarea = document.createElement('textarea');
		textarea.setAttribute('data-composer-plain-input', '');
		const button = document.createElement('button');
		button.draggable = true;
		document.body.append(textarea, button);
		textarea.focus();

		const event = new MouseEvent('mousedown', { button: 0, cancelable: true });
		Object.defineProperty(event, 'currentTarget', { value: button });
		preserveComposerFocusOnMouseDown(event);
		clearPendingComposerFocus();
		button.focus();
		restorePendingComposerFocusOnClick();
		expect(document.activeElement).toBe(button);
	});

	it('prevents mousedown blur when formatted markdown composer child is focused on non-draggable target', () => {
		setCoarsePointer(true);
		const host = document.createElement('div');
		host.setAttribute('data-composer-markdown-editor', '');
		const editable = document.createElement('div');
		editable.tabIndex = 0;
		host.appendChild(editable);
		const button = document.createElement('button');
		document.body.append(host, button);
		editable.focus();

		const event = new MouseEvent('mousedown', { button: 0, cancelable: true });
		Object.defineProperty(event, 'currentTarget', { value: button });
		preserveComposerFocusOnMouseDown(event);
		expect(event.defaultPrevented).toBe(true);
	});

	it('does nothing on fine-pointer desktops', () => {
		setCoarsePointer(false);
		const textarea = document.createElement('textarea');
		textarea.setAttribute('data-composer-plain-input', '');
		const button = document.createElement('button');
		document.body.append(textarea, button);
		textarea.focus();

		const event = new MouseEvent('mousedown', { button: 0, cancelable: true });
		Object.defineProperty(event, 'currentTarget', { value: button });
		preserveComposerFocusOnMouseDown(event);
		expect(event.defaultPrevented).toBe(false);
	});

	it('ignores secondary clicks, modified clicks, and non-composer focus', () => {
		setCoarsePointer(true);
		const other = document.createElement('input');
		document.body.appendChild(other);
		other.focus();

		const unrelated = new MouseEvent('mousedown', { button: 0, cancelable: true });
		preserveComposerFocusOnMouseDown(unrelated);
		expect(unrelated.defaultPrevented).toBe(false);

		const textarea = document.createElement('textarea');
		textarea.setAttribute('data-composer-plain-input', '');
		document.body.appendChild(textarea);
		textarea.focus();

		for (const init of [
			{ button: 2 },
			{ button: 0, ctrlKey: true },
			{ button: 0, metaKey: true },
			{ button: 0, shiftKey: true },
			{ button: 0, altKey: true },
		]) {
			const event = new MouseEvent('mousedown', { ...init, cancelable: true });
			preserveComposerFocusOnMouseDown(event);
			expect(event.defaultPrevented).toBe(false);
		}
	});
});
