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

function pointerDown(target: EventTarget, button: number, ctrlKey = false): boolean {
	return target.dispatchEvent(
		new PointerEvent('pointerdown', { bubbles: true, cancelable: true, button, ctrlKey }),
	);
}

function collapseCaret(node: Node, offset = 2): Selection {
	const selection = window.getSelection()!;
	selection.removeAllRanges();
	selection.collapse(node, offset);
	return selection;
}

function selectTextContents(node: Node): Selection {
	const range = document.createRange();
	range.selectNodeContents(node);
	const selection = window.getSelection()!;
	selection.removeAllRanges();
	selection.addRange(range);
	return selection;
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
	it('publishes clipped, uncovered editable and selection rectangles and clears native policy', () => {
		const setPointerPolicy = vi.fn();
		const suppressContextMenu = vi.fn();
		window.__GARCON_NATIVE__ = { version: 1, requestServerChooser() {}, keyboard: {
			setSteerShortcutActive() {}, setPointerPolicy, suppressContextMenu,
		} };
		try {
			const input = attach('<textarea></textarea>');
			const covered = attach('<input>');
			const text = attach('<p>Selected</p>');
			const overlay = attach('<div></div>');
			vi.spyOn(input, 'getBoundingClientRect').mockReturnValue(new DOMRect(-10, 0, 30, 20));
			vi.spyOn(covered, 'getBoundingClientRect').mockReturnValue(new DOMRect(40, 0, 20, 20));
			vi.spyOn(document, 'elementFromPoint').mockImplementation(x => x < 30 ? input : x < 60 ? overlay : text);
			const range = document.createRange();
			range.selectNodeContents(text);
			window.getSelection()?.addRange(range);
			vi.spyOn(range, 'getClientRects').mockReturnValue([new DOMRect(80, 0, 10, 10)] as unknown as DOMRectList);
			let frame!: FrameRequestCallback;
			vi.stubGlobal('requestAnimationFrame', (callback: FrameRequestCallback) => { frame = callback; return 1; });
			const dispose = bindIosContextMenuSuppression(true)!;
			frame(0);
			expect(setPointerPolicy).toHaveBeenCalledWith([
				{ x: 0, y: 0, width: 20, height: 20 }, { x: 80, y: 0, width: 10, height: 10 },
			]);
			pointerDown(input, 2);
			expect(suppressContextMenu).not.toHaveBeenCalled();
			pointerDown(overlay, 2);
			expect(suppressContextMenu).toHaveBeenCalledOnce();
			dispose();
			expect(setPointerPolicy).toHaveBeenLastCalledWith(null);
		} finally {
			delete window.__GARCON_NATIVE__;
		}
	});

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

	it('runs after element bubble handlers without re-preventing defaultPrevented menus', () => {
		bind();
		const customMenuHandler = vi.fn((event: Event) => event.preventDefault());
		const row = attach('<div><button type="button">Custom menu row</button></div>');
		const button = row.querySelector('button')!;
		button.addEventListener('contextmenu', customMenuHandler);
		const event = new MouseEvent('contextmenu', {
			bubbles: true,
			cancelable: true,
			button: 2,
		});
		const preventDefault = vi.spyOn(event, 'preventDefault');

		expect(button.dispatchEvent(event)).toBe(false);
		expect(customMenuHandler).toHaveBeenCalledTimes(1);
		expect(preventDefault).toHaveBeenCalledTimes(1);
		expect(event.defaultPrevented).toBe(true);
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

		for (const unrelatedTarget of [unrelated, unrelated.querySelector('button')!, tail]) {
			const active = selectTextContents(selected);
			expect(active.isCollapsed).toBe(false);
			expect(active.toString()).toBe('Selected transcript words');
			expect(contextMenuAllowed(unrelatedTarget)).toBe(false);
			expect(active.rangeCount).toBe(0);
		}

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

	it('removes both pointerdown and contextmenu listeners on cleanup with matching flags', () => {
		const chrome = attach('<div><button type="button">Chrome</button></div>');
		const button = chrome.querySelector('button')!;
		const composer = attach('<div class="ProseMirror" contenteditable="true">Draft text</div>');
		const removeEventListener = vi.spyOn(window, 'removeEventListener');
		const cleanup = bindIosContextMenuSuppression(true)!;

		collapseCaret(composer.firstChild!, 3);
		pointerDown(button, 2);
		expect(window.getSelection()?.rangeCount).toBe(0);
		expect(contextMenuAllowed(button)).toBe(false);

		cleanup();
		expect(removeEventListener).toHaveBeenCalledWith('pointerdown', expect.any(Function), true);
		expect(removeEventListener).toHaveBeenCalledWith('contextmenu', expect.any(Function));

		const selection = collapseCaret(composer.firstChild!, 3);
		pointerDown(button, 2);
		expect(selection.rangeCount).toBe(1);
		expect(contextMenuAllowed(button)).toBe(true);
		cleanup();
		expect(contextMenuAllowed(button)).toBe(true);
	});

	it('clears collapsed composer carets on capture pointerdown button 2 only on non-exempt targets', () => {
		bind();
		const composer = attach('<div class="ProseMirror" contenteditable="true">Draft words</div>');
		const chrome = attach(
			'<div><button type="button">Sidebar row</button><div data-workspace-window-titlebar><span>Window tab</span></div></div>',
		);
		const rowButton = chrome.querySelector('button')!;
		const tabLabel = chrome.querySelector('[data-workspace-window-titlebar] span')!;
		const textarea = attach('<textarea></textarea>');
		const link = attach('<a href="https://example.test/page">Link</a>');
		const image = attach('<img alt="Preview" />');
		const xterm = attach('<div class="xterm"><span>term</span></div>').querySelector('span')!;

		let selection = collapseCaret(composer.firstChild!, 4);
		expect(selection.rangeCount).toBe(1);
		pointerDown(rowButton, 0);
		expect(selection.rangeCount).toBe(1);
		expect(composer.contains(selection.anchorNode)).toBe(true);

		selection = collapseCaret(composer.firstChild!, 4);
		expect(pointerDown(rowButton, 2)).toBe(true);
		expect(selection.rangeCount).toBe(0);

		selection = collapseCaret(composer.firstChild!, 4);
		pointerDown(tabLabel, 2);
		expect(selection.rangeCount).toBe(0);

		for (const exemptTarget of [composer, composer.firstChild!, textarea, link, image, xterm]) {
			selection = collapseCaret(composer.firstChild!, 2);
			pointerDown(exemptTarget, 2);
			expect(selection.rangeCount).toBe(1);
			expect(composer.contains(selection.anchorNode)).toBe(true);
		}
	});

	it('keeps non-collapsed text selections intact through capture pointerdown for contextmenu capture', () => {
		bind();
		const message = attach('<div><p>Selected message words</p></div>');
		const paragraph = message.querySelector('p')!;
		let selection = selectTextContents(paragraph);
		expect(selection.isCollapsed).toBe(false);
		expect(selection.toString()).toBe('Selected message words');

		pointerDown(paragraph, 2);
		expect(selection.rangeCount).toBe(1);
		expect(selection.isCollapsed).toBe(false);
		expect(selection.toString()).toBe('Selected message words');

		let capturedText: string | null = null;
		paragraph.addEventListener(
			'contextmenu',
			(event) => {
				capturedText = window.getSelection()?.toString() ?? null;
				event.preventDefault();
			},
			{ capture: true, once: true },
		);
		expect(contextMenuAllowed(paragraph)).toBe(false);
		expect(capturedText).toBe('Selected message words');
		expect(window.getSelection()?.rangeCount).toBe(0);

		selection = selectTextContents(paragraph);
		pointerDown(paragraph, 2);
		expect(contextMenuAllowed(paragraph)).toBe(true);
		expect(selection.rangeCount).toBe(1);
		expect(selection.toString()).toBe('Selected message words');
	});

	it('clears leftover selection on defaultPrevented contextmenu over chrome only and spares editables', () => {
		bind();
		const composer = attach('<div class="ProseMirror" contenteditable="true">Composer text</div>');
		const chrome = attach(
			'<div><button type="button">Window tab</button><button type="button">Other tab</button></div>',
		);
		const [firstTab, secondTab] = Array.from(chrome.querySelectorAll('button'));
		for (const tab of [firstTab!, secondTab!]) {
			tab.addEventListener('contextmenu', (event) => event.preventDefault());
		}

		let selection = collapseCaret(composer.firstChild!, 5);
		const removeAllRanges = vi.spyOn(selection, 'removeAllRanges');
		expect(contextMenuAllowed(firstTab!)).toBe(false);
		expect(removeAllRanges).toHaveBeenCalledTimes(1);
		expect(selection.rangeCount).toBe(0);

		selection = selectTextContents(composer);
		expect(selection.isCollapsed).toBe(false);
		removeAllRanges.mockClear();
		expect(contextMenuAllowed(secondTab!)).toBe(false);
		expect(removeAllRanges).toHaveBeenCalledTimes(1);
		expect(selection.rangeCount).toBe(0);

		const textarea = attach('<textarea></textarea>');
		textarea.addEventListener('contextmenu', (event) => event.preventDefault());
		selection = collapseCaret(composer.firstChild!, 3);
		expect(contextMenuAllowed(textarea)).toBe(false);
		expect(selection.rangeCount).toBe(1);
		expect(composer.contains(selection.anchorNode)).toBe(true);

		composer.addEventListener('contextmenu', (event) => event.preventDefault());
		selection = selectTextContents(composer);
		expect(contextMenuAllowed(composer.firstChild!)).toBe(false);
		expect(selection.rangeCount).toBe(1);
		expect(selection.toString()).toBe('Composer text');
	});

	it('clears leftover caret and prevents default on unconsumed non-editable contextmenu', () => {
		bind();
		const composer = attach('<div class="ProseMirror" contenteditable="true">Composer draft</div>');
		const chrome = attach('<div><button type="button">Chrome button</button></div>');
		const button = chrome.querySelector('button')!;
		const selection = collapseCaret(composer.firstChild!, 6);
		const removeAllRanges = vi.spyOn(selection, 'removeAllRanges');
		const event = new MouseEvent('contextmenu', {
			bubbles: true,
			cancelable: true,
			button: 2,
		});

		expect(button.dispatchEvent(event)).toBe(false);
		expect(event.defaultPrevented).toBe(true);
		expect(removeAllRanges).toHaveBeenCalledTimes(1);
		expect(selection.rangeCount).toBe(0);
	});

	it.each([
		['[contenteditable]', '<div class="ProseMirror" contenteditable="true">Draft words</div>'],
		['.cm-content', '<div class="cm-content" tabindex="0">Code words</div>'],
	])(
		'blurs a focused %s editor and clears selection on chrome pointerdown and contextmenu',
		(_label, html) => {
			bind();
			const editor = attach(html);
			const chrome = attach('<div><button type="button">Chrome row</button></div>');
			const button = chrome.querySelector('button')!;

			editor.focus();
			expect(document.activeElement).toBe(editor);
			const pointerSelection = collapseCaret(editor.firstChild!, 4);
			pointerDown(button, 2);
			expect(document.activeElement).not.toBe(editor);
			expect(pointerSelection.rangeCount).toBe(0);

			editor.focus();
			expect(document.activeElement).toBe(editor);
			const contextSelection = collapseCaret(editor.firstChild!, 3);
			expect(contextMenuAllowed(button)).toBe(false);
			expect(document.activeElement).not.toBe(editor);
			expect(contextSelection.rangeCount).toBe(0);
		},
	);

	it('treats Ctrl+Click as a secondary pointerdown while leaving plain left click alone', () => {
		bind();
		const editor = attach('<div contenteditable="true">Editor text</div>');
		const button = attach('<button type="button">Chrome</button>');

		editor.focus();
		let selection = collapseCaret(editor.firstChild!, 4);
		pointerDown(button, 0, false);
		expect(document.activeElement).toBe(editor);
		expect(selection.rangeCount).toBe(1);

		pointerDown(button, 0, true);
		expect(document.activeElement).not.toBe(editor);
		expect(selection.rangeCount).toBe(0);

		editor.focus();
		selection = selectTextContents(editor);
		expect(selection.isCollapsed).toBe(false);
		pointerDown(button, 0, false);
		expect(document.activeElement).toBe(editor);
		expect(selection.rangeCount).toBe(1);

		pointerDown(button, 0, true);
		expect(document.activeElement).not.toBe(editor);
		expect(selection.rangeCount).toBe(0);
	});

	it('clears non-collapsed editable selections on chrome pointerdown but keeps read-only selections', () => {
		bind();
		const button = attach('<button type="button">Chrome tab</button>');
		const editors = [
			attach('<div contenteditable="true">Editable content</div>'),
			attach('<div class="cm-content" tabindex="0">Code content</div>'),
		];

		for (const editor of editors) {
			editor.focus();
			expect(document.activeElement).toBe(editor);
			const selection = selectTextContents(editor);
			expect(selection.isCollapsed).toBe(false);
			pointerDown(button, 2);
			expect(document.activeElement).not.toBe(editor);
			expect(selection.rangeCount).toBe(0);
		}

		const composer = editors[0]!;
		const paragraph = attach('<p>Read only message text</p>');
		composer.focus();
		const readOnlySelection = selectTextContents(paragraph);
		expect(readOnlySelection.isCollapsed).toBe(false);
		pointerDown(button, 2);
		expect(readOnlySelection.rangeCount).toBe(1);
		expect(readOnlySelection.toString()).toBe('Read only message text');
		expect(document.activeElement).toBe(composer);
	});

	it('keeps focus and selection in a focused input for combobox option right-clicks', () => {
		bind();
		const input = attach('<input type="text" />');
		const listbox = attach(
			'<div role="listbox"><div role="option"><span>Suggestion</span></div></div>',
		);
		listbox.addEventListener('pointerdown', (event) => event.preventDefault());
		const option = listbox.querySelector<HTMLElement>('[role="option"]')!;
		const optionLabel = option.querySelector('span')!;
		const paragraph = attach('<p>Reference text</p>');

		input.focus();
		expect(document.activeElement).toBe(input);
		const selection = collapseCaret(paragraph.firstChild!, 2);
		expect(selection.rangeCount).toBe(1);
		const removeAllRanges = vi.spyOn(selection, 'removeAllRanges');
		const blur = vi.spyOn(input, 'blur');

		pointerDown(optionLabel, 2);
		expect(document.activeElement).toBe(input);
		expect(removeAllRanges).not.toHaveBeenCalled();
		expect(blur).not.toHaveBeenCalled();
		expect(selection.rangeCount).toBe(1);

		expect(contextMenuAllowed(optionLabel)).toBe(false);
		expect(removeAllRanges).not.toHaveBeenCalled();
		expect(blur).not.toHaveBeenCalled();
		expect(document.activeElement).toBe(input);
		expect(selection.rangeCount).toBe(1);

		option.addEventListener('contextmenu', (event) => event.preventDefault());
		expect(contextMenuAllowed(option)).toBe(false);
		expect(removeAllRanges).not.toHaveBeenCalled();
		expect(document.activeElement).toBe(input);

		const chromeButton = attach('<button type="button">Outside chrome</button>');
		chromeButton.focus();
		expect(document.activeElement).toBe(chromeButton);
		selectTextContents(paragraph);
		expect(contextMenuAllowed(optionLabel)).toBe(false);
		expect(window.getSelection()?.rangeCount).toBe(0);
	});

	it('runs the secondary pointerdown handler in capture phase before stopPropagation', () => {
		bind();
		const composer = attach('<div contenteditable="true">Composer draft</div>');
		const rowButton = attach('<button type="button">Sidebar row</button>');
		rowButton.addEventListener('pointerdown', (event) => event.stopPropagation());
		const windowBubbleListener = vi.fn();
		window.addEventListener('pointerdown', windowBubbleListener, { once: true });
		cleanups.push(() => window.removeEventListener('pointerdown', windowBubbleListener));

		composer.focus();
		const selection = collapseCaret(composer.firstChild!, 2);
		pointerDown(rowButton, 2);

		expect(windowBubbleListener).not.toHaveBeenCalled();
		expect(document.activeElement).not.toBe(composer);
		expect(selection.rangeCount).toBe(0);
	});

	it('blurs a focused input on secondary pointerdown when selection rangeCount is already zero', () => {
		bind();
		const input = attach('<input type="text" />');
		const chrome = attach('<button type="button">Chrome tab</button>');

		input.focus();
		expect(document.activeElement).toBe(input);
		window.getSelection()?.removeAllRanges();
		expect(window.getSelection()?.rangeCount).toBe(0);

		pointerDown(chrome, 2);
		expect(document.activeElement).not.toBe(input);
	});

	it('keeps focus on a textarea for [data-owns-pointer-focus] on secondary, Ctrl+Click, and contextmenu', () => {
		bind();
		const textarea = attach('<textarea></textarea>');
		const owner = attach(
			'<div data-owns-pointer-focus><canvas></canvas><button type="button">Modifier</button></div>',
		);
		const canvas = owner.querySelector('canvas')!;
		const modifier = owner.querySelector('button')!;
		const selection = window.getSelection()!;
		const removeAllRanges = vi.spyOn(selection, 'removeAllRanges');

		textarea.focus();
		expect(document.activeElement).toBe(textarea);

		pointerDown(canvas, 2);
		expect(document.activeElement).toBe(textarea);
		pointerDown(modifier, 0, true);
		expect(document.activeElement).toBe(textarea);
		pointerDown(modifier, 0, false);
		expect(document.activeElement).toBe(textarea);

		const unconsumed = new MouseEvent('contextmenu', {
			bubbles: true,
			cancelable: true,
			button: 2,
		});
		expect(canvas.dispatchEvent(unconsumed)).toBe(false);
		expect(unconsumed.defaultPrevented).toBe(true);
		expect(document.activeElement).toBe(textarea);

		const targetPrevent = vi.fn((event: Event) => event.preventDefault());
		owner.addEventListener('contextmenu', targetPrevent);
		const alreadyPrevented = new MouseEvent('contextmenu', {
			bubbles: true,
			cancelable: true,
			button: 2,
		});
		const preventSpy = vi.spyOn(alreadyPrevented, 'preventDefault');
		expect(modifier.dispatchEvent(alreadyPrevented)).toBe(false);
		expect(alreadyPrevented.defaultPrevented).toBe(true);
		expect(targetPrevent).toHaveBeenCalledTimes(1);
		expect(preventSpy).toHaveBeenCalledTimes(1);

		expect(document.activeElement).toBe(textarea);
		expect(removeAllRanges).not.toHaveBeenCalled();
	});
});

function nativePolicy() {
	const setPointerPolicy = vi.fn();
	const suppressContextMenu = vi.fn();
	window.__GARCON_NATIVE__ = { version: 1, requestServerChooser() {}, keyboard: {
		setSteerShortcutActive() {}, setPointerPolicy, suppressContextMenu,
	} };
	let frame: FrameRequestCallback | undefined;
	const request = vi.fn((callback: FrameRequestCallback) => { frame = callback; return 1; });
	vi.stubGlobal('requestAnimationFrame', request);
	vi.stubGlobal('cancelAnimationFrame', () => { frame = undefined; });
	const dispose = bindIosContextMenuSuppression(true)!;
	const flush = () => {
		const current = frame;
		frame = undefined;
		current?.(0);
		return setPointerPolicy.mock.calls.at(-1)?.[0];
	};
	return { flush, request, dispose, setPointerPolicy, suppressContextMenu };
}

describe('native passthrough geometry', () => {
	afterEach(() => {
		delete window.__GARCON_NATIVE__;
		vi.useRealTimers();
	});

	it('prioritizes the browser canvas and focused editor over wrapped links and images', () => {
		const image = attach('<img>');
		const links = Array.from({ length: 70 }, () => attach('<a href="/"></a>'));
		const canvas = attach('<canvas data-owns-pointer-focus></canvas>');
		const input = attach('<input>');
		input.focus();
		vi.spyOn(image, 'getBoundingClientRect').mockReturnValue(new DOMRect(50, 0, 10, 10));
		links.forEach((link, i) => {
			vi.spyOn(link, 'getClientRects').mockReturnValue([
				new DOMRect(100 + i, 0, 10, 10), new DOMRect(100 + i, 15, 10, 10),
			] as unknown as DOMRectList);
		});
		vi.spyOn(canvas, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 0, 40, 40));
		vi.spyOn(input, 'getBoundingClientRect').mockReturnValue(new DOMRect(70, 0, 10, 10));
		vi.spyOn(document, 'elementFromPoint').mockImplementation(x =>
			x === 20 ? image : x < 40 ? canvas : x < 60 ? image : x < 90 ? input : links[x - 105]);
		const policy = nativePolicy();
		try {
			const rects = policy.flush();
			expect(rects).toHaveLength(64);
			expect(rects.slice(0, 6).map((rect: DOMRect) => rect.x)).toEqual([70, 0, 50, 100, 100, 101]);
			pointerDown(canvas, 2);
			expect(policy.suppressContextMenu).toHaveBeenCalledOnce();
		} finally {
			policy.dispose();
		}
	});

	it('clips tall editors and selections in both axes and excludes inert and covered surfaces', () => {
		const box = attach('<div style="overflow:hidden"><div class="cm-content">text</div></div>');
		const editor = box.firstElementChild!;
		const inert = attach('<div inert><textarea></textarea></div>').firstElementChild!;
		const hidden = attach('<select></select>');
		vi.spyOn(box, 'getBoundingClientRect').mockReturnValue(new DOMRect(10, 30, 120, 50));
		for (const element of [editor, inert]) {
			vi.spyOn(element, 'getBoundingClientRect').mockReturnValue(new DOMRect(-20, -100, 200, 500));
		}
		vi.spyOn(hidden, 'getBoundingClientRect').mockReturnValue(new DOMRect(200, 0, 50, 50));
		vi.spyOn(document, 'elementFromPoint').mockImplementation(x => x > 190 ? null : x === 90 ? inert : editor);
		const range = document.createRange();
		range.selectNodeContents(editor);
		window.getSelection()?.addRange(range);
		vi.spyOn(range, 'getClientRects').mockReturnValue([new DOMRect(15, 0, 15, 200)] as unknown as DOMRectList);
		const policy = nativePolicy();
		try {
			expect(policy.flush()).toEqual([
				{ x: 10, y: 30, width: 120, height: 50 },
				{ x: 15, y: 30, width: 15, height: 50 },
			]);
		} finally {
			policy.dispose();
		}
	});

	it.each(['textarea', 'parent', 'child-first', 'parent-first', 'equal', 'unrelated'] as const)('preserves stationary coverage at the limit when scrolling %s', target => {
		const pane = attach('<section><textarea></textarea></section>');
		const textarea = pane.querySelector('textarea')!;
		const unrelated = attach('<section></section>');
		const links = Array.from({ length: 63 }, () => attach('<a href="/"></a>'));
		vi.spyOn(pane, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 0, 80, 80));
		vi.spyOn(textarea, 'getBoundingClientRect').mockReturnValue(
			target === 'equal' ? new DOMRect(0, 0, 80, 80) : new DOMRect(10, 10, 40, 40),
		);
		vi.spyOn(unrelated, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 100, 80, 80));
		links.forEach((link, i) => {
			vi.spyOn(link, 'getClientRects').mockReturnValue([new DOMRect(100, i * 4, 20, 4)] as unknown as DOMRectList);
		});
		vi.spyOn(document, 'elementFromPoint').mockImplementation((x, y) => x < 80 ? textarea : links[Math.floor(y / 4)]);
		const policy = nativePolicy();
		try {
			const initial = policy.flush();
			expect(initial).toHaveLength(64);
			const scrollers = {
				textarea: [textarea], parent: [pane], unrelated: [unrelated],
				'child-first': [textarea, pane], 'parent-first': [pane, textarea], equal: [textarea, pane],
			}[target];
			for (const scroller of scrollers) scroller.dispatchEvent(new Event('scroll'));
			const result = policy.setPointerPolicy.mock.calls.at(-1)?.[0];
			if (target === 'unrelated') expect(result).toBeNull();
			else {
				expect(result).toHaveLength(64);
				expect(result[0]).toEqual(target === 'textarea' ? initial[0] : { x: 0, y: 0, width: 80, height: 80 });
				expect(result.slice(1)).toEqual(initial.slice(1));
			}
		} finally {
			policy.dispose();
		}
	});

	it.each(['timer', 'scrollend'])('opens only the clipped scrolling pane until %s', trigger => {
		vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
		const box = attach('<div style="overflow:hidden"><section><input></section></div>');
		const pane = box.querySelector('section')!;
		const input = box.querySelector('input')!;
		let top = 80;
		vi.spyOn(box, 'getBoundingClientRect').mockReturnValue(new DOMRect(200, 0, 300, 150));
		vi.spyOn(pane, 'getBoundingClientRect').mockReturnValue(new DOMRect(100, -20, 400, 200));
		vi.spyOn(input, 'getBoundingClientRect').mockImplementation(() => new DOMRect(220, top, 60, 20));
		vi.spyOn(document, 'elementFromPoint').mockReturnValue(input);
		const policy = nativePolicy();
		try {
			expect(policy.flush()).toEqual([{ x: 220, y: 80, width: 60, height: 20 }]);
			top = 30;
			pane.dispatchEvent(new Event('scroll'));
			expect(policy.setPointerPolicy).toHaveBeenLastCalledWith([
				{ x: 200, y: 0, width: 300, height: 150 },
			]);
			pane.dispatchEvent(new Event('scroll'));
			expect(policy.setPointerPolicy).toHaveBeenCalledTimes(2);
			if (trigger === 'timer') vi.advanceTimersByTime(250);
			else pane.dispatchEvent(new Event('scrollend'));
			expect(policy.flush()).toEqual([{ x: 220, y: 30, width: 60, height: 20 }]);
		} finally {
			policy.dispose();
		}
	});

	it.each(['timer', 'scrollend'])('clears stale input geometry immediately and republishes on %s', trigger => {
		vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
		const input = attach('<input>');
		let top = 80;
		vi.spyOn(input, 'getBoundingClientRect').mockImplementation(() => new DOMRect(10, top, 60, 20));
		vi.spyOn(document, 'elementFromPoint').mockReturnValue(input);
		const policy = nativePolicy();
		try {
			expect(policy.flush()).toEqual([{ x: 10, y: 80, width: 60, height: 20 }]);
			top = 30;
			window.dispatchEvent(new Event('scroll'));
			expect(policy.setPointerPolicy).toHaveBeenLastCalledWith(null);
			vi.advanceTimersByTime(249);
			expect(policy.request).toHaveBeenCalledOnce();
			if (trigger === 'timer') vi.advanceTimersByTime(1);
			else window.dispatchEvent(new Event('scrollend'));
			expect(policy.flush()).toEqual([{ x: 10, y: 30, width: 60, height: 20 }]);
		} finally {
			policy.dispose();
		}
	});

	it('coalesces mutations and lets input preempt pending background work', async () => {
		const input = attach('<input>');
		const policy = nativePolicy();
		policy.flush();
		input.className = 'expanded';
		await vi.waitFor(() => expect(policy.request).toHaveBeenCalledTimes(2));
		expect(policy.setPointerPolicy).toHaveBeenCalledOnce();
		policy.flush();
		window.dispatchEvent(new Event('scroll'));
		input.dispatchEvent(new Event('input'));
		expect(policy.request).toHaveBeenCalledTimes(3);
		policy.flush();
		window.dispatchEvent(new Event('scroll'));
		window.dispatchEvent(new Event('scrollend'));
		expect(policy.request).toHaveBeenCalledTimes(4);
		policy.dispose();
		expect(policy.flush()).toBeNull();
	});

	it('refreshes during streaming scroll and prioritizes new targets in another pane', async () => {
		vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
		const stream = attach('<div></div>');
		const policy = nativePolicy();
		policy.flush();
		const scroll = () => stream.dispatchEvent(new Event('scroll'));
		for (let i = 0; i < 3; i++) {
			scroll();
			vi.advanceTimersByTime(100);
		}
		expect(policy.request).toHaveBeenCalledTimes(2);
		policy.flush();
		const canvas = attach('<canvas data-owns-pointer-focus></canvas>');
		const input = attach('<input>');
		vi.spyOn(canvas, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 0, 40, 40));
		vi.spyOn(input, 'getBoundingClientRect').mockReturnValue(new DOMRect(50, 0, 20, 20));
		vi.spyOn(document, 'elementFromPoint').mockImplementation(x => x < 40 ? canvas : input);
		for (const [target, event] of [[canvas, 'pointerover'], [input, 'focusin']] as const) {
			scroll();
			vi.advanceTimersByTime(100);
			target.dispatchEvent(new Event(event, { bubbles: true }));
			scroll();
			expect(policy.flush()).toHaveLength(2);
		}
		expect(policy.request).toHaveBeenCalledTimes(4);
		scroll();
		policy.dispose();
		scroll();
		input.hidden = true;
		input.dispatchEvent(new Event('input'));
		await vi.advanceTimersByTimeAsync(500);
		expect(policy.request).toHaveBeenCalledTimes(4);
		expect(policy.flush()).toBeNull();
	});
});
