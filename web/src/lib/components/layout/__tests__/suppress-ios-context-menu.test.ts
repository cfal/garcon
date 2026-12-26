import { afterEach, describe, expect, it, vi } from 'vitest';
import { bindIosContextMenuSuppression } from '../suppress-ios-context-menu.js';

const cleanups: (() => void)[] = [];
const mounted: HTMLElement[] = [];

function bind(override?: boolean): () => void {
	const cleanup = bindIosContextMenuSuppression(override);
	expect(cleanup).toBeTypeOf('function');
	const bound = cleanup as () => void;
	cleanups.push(bound);
	return bound;
}

function attach(html: string): HTMLElement {
	const wrapper = document.createElement('div');
	wrapper.innerHTML = html;
	const element = wrapper.firstElementChild as HTMLElement;
	document.body.appendChild(element);
	mounted.push(element);
	return element;
}

function contextMenuAllowed(target: EventTarget): boolean {
	return target.dispatchEvent(
		new MouseEvent('contextmenu', { bubbles: true, cancelable: true, button: 2 }),
	);
}

function stubCssSupport(supported: boolean) {
	const supports = vi.fn(() => supported);
	vi.stubGlobal('CSS', { supports });
	return supports;
}

afterEach(() => {
	vi.restoreAllMocks();
	vi.unstubAllGlobals();
	for (const cleanup of cleanups.splice(0)) cleanup();
	for (const element of mounted.splice(0)) element.remove();
	window.getSelection()?.removeAllRanges?.();
});

describe('bindIosContextMenuSuppression', () => {
	it('does nothing when WebKit touch-callout is unsupported', () => {
		const supports = stubCssSupport(false);
		const chrome = attach('<div><button type="button">Chrome action</button></div>');
		const button = chrome.querySelector('button')!;

		expect(bindIosContextMenuSuppression()).toBeUndefined();
		expect(supports).toHaveBeenCalledWith('-webkit-touch-callout', 'none');
		expect(contextMenuAllowed(button)).toBe(true);
	});

	it('does nothing when CSS or CSS.supports is unavailable', () => {
		vi.stubGlobal('CSS', undefined);
		expect(bindIosContextMenuSuppression()).toBeUndefined();

		vi.stubGlobal('CSS', {});
		expect(bindIosContextMenuSuppression()).toBeUndefined();

		const chrome = attach('<div></div>');
		expect(contextMenuAllowed(chrome)).toBe(true);
	});

	it('honors explicit overrides over CSS.supports', () => {
		const supports = stubCssSupport(false);
		bind(true);
		expect(supports).not.toHaveBeenCalled();
		const chrome = attach('<div></div>');
		expect(contextMenuAllowed(chrome)).toBe(false);

		vi.stubGlobal('CSS', { supports: vi.fn(() => true) });
		expect(bindIosContextMenuSuppression(false)).toBeUndefined();
	});

	it('detects WebKit via -webkit-touch-callout support and cancels chrome context menus', () => {
		const supports = stubCssSupport(true);
		bind();

		expect(supports).toHaveBeenCalledWith('-webkit-touch-callout', 'none');
		const chrome = attach('<div data-workspace-chat-list><span>Row label</span></div>');
		expect(contextMenuAllowed(chrome)).toBe(false);
		expect(contextMenuAllowed(chrome.querySelector('span')!)).toBe(false);

		const button = attach('<button type="button">Action</button>');
		expect(contextMenuAllowed(button)).toBe(false);
		expect(contextMenuAllowed(window)).toBe(false);
	});

	it('cancels text-node targets inside non-editable chrome', () => {
		bind();
		const chrome = attach('<div><span>Chrome text</span></div>');
		const textNode = chrome.querySelector('span')!.firstChild!;

		expect(contextMenuAllowed(textNode)).toBe(false);
	});

	it('runs after element bubble handlers and leaves defaultPrevented menus alone', () => {
		bind();
		const getSelection = vi.spyOn(window, 'getSelection');
		const customMenuHandler = vi.fn((event: Event) => event.preventDefault());
		const row = attach('<div><button type="button">Custom menu row</button></div>');
		const button = row.querySelector('button')!;
		button.addEventListener('contextmenu', customMenuHandler);

		expect(contextMenuAllowed(button)).toBe(false);
		expect(customMenuHandler).toHaveBeenCalledTimes(1);
		expect(getSelection).not.toHaveBeenCalled();
	});

	it('leaves an ancestor custom context menu trigger alone when it prevents default', () => {
		bind();
		const row = attach('<div><span>Inside custom trigger</span></div>');
		row.addEventListener('contextmenu', (event) => event.preventDefault());

		expect(contextMenuAllowed(row.querySelector('span')!)).toBe(false);
	});

	it.each([
		['input', '<input type="text" />'],
		['textarea', '<textarea></textarea>'],
		['select descendant option', '<select><option value="a">A</option></select>'],
		['contenteditable empty attribute child', '<div contenteditable=""><span>Edit me</span></div>'],
		['contenteditable true descendant', '<div contenteditable="true"><p>Edit me</p></div>'],
		['contenteditable plaintext-only', '<div contenteditable="plaintext-only">Plain</div>'],
		['CodeMirror .cm-content child', '<div class="cm-content"><span>Code</span></div>'],
		['link descendant', '<a href="https://example.test/item"><span>Open</span></a>'],
		['image', '<img alt="Preview" />'],
		['terminal child', '<div class="xterm"><div class="xterm-screen">term</div></div>'],
	])('preserves native context menu for %s', (_label, html) => {
		bind();
		const container = attach(html);
		const leaf = container.querySelector('span, p, option, button, .xterm-screen') ?? container;
		const getSelection = vi.spyOn(window, 'getSelection');

		expect(contextMenuAllowed(container)).toBe(true);
		expect(contextMenuAllowed(leaf)).toBe(true);
		expect(getSelection).not.toHaveBeenCalled();
	});

	it('preserves native context menu for a text node inside contenteditable and .cm-content', () => {
		bind();
		const editable = attach('<div contenteditable="true">Typed text</div>');
		const codeMirror = attach('<div class="cm-content">Code text</div>');

		expect(contextMenuAllowed(editable.firstChild!)).toBe(true);
		expect(contextMenuAllowed(codeMirror.firstChild!)).toBe(true);
	});

	it('only exempts .cm-content rather than surrounding non-editor chrome', () => {
		bind();
		const editor = attach('<div class="cm-editor"><div class="cm-content">Code</div></div>');

		expect(contextMenuAllowed(editor.querySelector('.cm-content')!)).toBe(true);
		expect(contextMenuAllowed(editor)).toBe(false);
	});

	it('does not exempt contenteditable="false" or anchors without href', () => {
		bind();
		const nonEditable = attach('<div contenteditable="false">Read only</div>');
		const bareAnchor = attach('<a>Not a link</a>');

		expect(contextMenuAllowed(nonEditable)).toBe(false);
		expect(contextMenuAllowed(bareAnchor)).toBe(false);
	});

	it('preserves native menu only at the selected text and suppresses unrelated chrome while selected', () => {
		bind();
		const pane = attach('<div><p><span>Selected transcript words</span> unselected tail</p></div>');
		const selected = pane.querySelector('span')!;
		const paragraph = pane.querySelector('p')!;
		const tail = paragraph.querySelector('span')?.nextSibling as Node;
		const unrelated = attach(
			'<div data-workspace-window-titlebar><button type="button">Other pane chrome</button></div>',
		);
		const range = document.createRange();
		range.selectNodeContents(selected);
		const selection = window.getSelection()!;
		selection.removeAllRanges();
		selection.addRange(range);

		expect(selection.isCollapsed).toBe(false);
		expect(selection.toString()).toBe('Selected transcript words');
		expect(contextMenuAllowed(selected)).toBe(true);
		expect(contextMenuAllowed(selected.firstChild!)).toBe(true);
		expect(contextMenuAllowed(paragraph)).toBe(true);

		expect(contextMenuAllowed(unrelated)).toBe(false);
		expect(contextMenuAllowed(unrelated.querySelector('button')!)).toBe(false);
		expect(contextMenuAllowed(tail)).toBe(false);

		selection.removeAllRanges();
		expect(contextMenuAllowed(selected)).toBe(false);
	});

	it('scopes selection exemption through containsNode when ranges are unavailable', () => {
		bind();
		const selectedBox = attach('<div>Selected</div>');
		const otherChrome = attach('<div>Chrome</div>');
		const containsNode = vi.fn((node: Node, partial?: boolean) => {
			return partial === true && node === selectedBox;
		});
		vi.spyOn(window, 'getSelection').mockReturnValue({
			isCollapsed: false,
			toString: () => 'Selected',
			rangeCount: 0,
			containsNode,
		} as unknown as Selection);

		expect(contextMenuAllowed(selectedBox)).toBe(true);
		expect(contextMenuAllowed(otherChrome)).toBe(false);
		expect(containsNode).toHaveBeenCalledWith(selectedBox, true);
	});

	it('falls back to anchor and focus containment when range and containsNode APIs are absent', () => {
		bind();
		const selectedBox = attach('<div>Fallback selection</div>');
		const otherChrome = attach('<div>Other chrome</div>');
		const getSelection = vi.spyOn(window, 'getSelection');
		getSelection.mockReturnValue({
			isCollapsed: false,
			toString: () => 'Fallback',
			anchorNode: selectedBox.firstChild,
			focusNode: selectedBox.firstChild,
		} as unknown as Selection);

		expect(contextMenuAllowed(selectedBox)).toBe(true);
		expect(contextMenuAllowed(otherChrome)).toBe(false);
	});

	it('cancels context menu for collapsed selections', () => {
		bind();
		const paragraph = attach('<p>Collapsed selection</p>');
		const selection = window.getSelection()!;
		selection.removeAllRanges();
		selection.collapse(paragraph.firstChild!, 3);

		expect(selection.isCollapsed).toBe(true);
		expect(contextMenuAllowed(paragraph)).toBe(false);
	});

	it('cancels context menu when selection anchors are detached or outside the page', () => {
		bind();
		const chrome = attach('<div></div>');
		const detached = document.createTextNode('detached');
		const attached = attach('<span>attached</span>');
		const base = {
			isCollapsed: false,
			toString: () => 'selected text',
			anchorNode: attached,
			focusNode: attached,
		};

		const getSelection = vi.spyOn(window, 'getSelection');
		getSelection.mockReturnValue({
			...base,
			anchorNode: detached,
		} as unknown as Selection);
		expect(contextMenuAllowed(chrome)).toBe(false);

		getSelection.mockReturnValue({
			...base,
			focusNode: detached,
		} as unknown as Selection);
		expect(contextMenuAllowed(chrome)).toBe(false);

		getSelection.mockReturnValue({
			...base,
			anchorNode: null,
		} as unknown as Selection);
		expect(contextMenuAllowed(chrome)).toBe(false);

		getSelection.mockReturnValue({
			...base,
			toString: () => '',
		} as unknown as Selection);
		expect(contextMenuAllowed(chrome)).toBe(false);

		getSelection.mockReturnValue(null as unknown as Selection);
		expect(contextMenuAllowed(chrome)).toBe(false);
	});

	it('removes the window listener on cleanup', () => {
		const chrome = attach('<div></div>');
		const cleanup = bindIosContextMenuSuppression(true)!;

		expect(contextMenuAllowed(chrome)).toBe(false);
		cleanup();
		expect(contextMenuAllowed(chrome)).toBe(true);
		cleanup();
		expect(contextMenuAllowed(chrome)).toBe(true);
	});
});
