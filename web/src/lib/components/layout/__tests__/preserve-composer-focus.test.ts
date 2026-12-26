import { afterEach, describe, expect, it, vi } from 'vitest';
import { preserveComposerFocusOnMouseDown } from '../preserve-composer-focus.js';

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
		vi.unstubAllGlobals();
		document.body.innerHTML = '';
	});

	it('prevents mousedown blur on coarse-pointer devices when plain composer textarea is focused', () => {
		setCoarsePointer(true);
		const textarea = document.createElement('textarea');
		textarea.setAttribute('data-composer-plain-input', '');
		document.body.appendChild(textarea);
		textarea.focus();

		const event = new MouseEvent('mousedown', { button: 0, cancelable: true });
		preserveComposerFocusOnMouseDown(event);
		expect(event.defaultPrevented).toBe(true);
	});

	it('prevents mousedown blur when formatted markdown composer child is focused', () => {
		setCoarsePointer(true);
		const host = document.createElement('div');
		host.setAttribute('data-composer-markdown-editor', '');
		const editable = document.createElement('div');
		editable.tabIndex = 0;
		host.appendChild(editable);
		document.body.appendChild(host);
		editable.focus();

		const event = new MouseEvent('mousedown', { button: 0, cancelable: true });
		preserveComposerFocusOnMouseDown(event);
		expect(event.defaultPrevented).toBe(true);
	});

	it('does nothing on fine-pointer desktops so native drag-and-drop stays untouched', () => {
		setCoarsePointer(false);
		const textarea = document.createElement('textarea');
		textarea.setAttribute('data-composer-plain-input', '');
		document.body.appendChild(textarea);
		textarea.focus();

		const event = new MouseEvent('mousedown', { button: 0, cancelable: true });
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
