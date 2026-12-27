import { cleanup, render, screen } from '@testing-library/svelte';
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import type { TiptapEditorHTMLElement } from '@tiptap/core';
import type { EditorView } from '@tiptap/pm/view';
import { resolveComposerKeydownAction } from '$lib/chat/composer/composer-shortcuts.js';
import { isAppleTouchWebKit } from '$lib/layout/apple-touch-webkit.js';

const IPAD_USER_AGENT =
	'Mozilla/5.0 (iPad; CPU OS 17_4 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.4 Mobile/15E148 Safari/604.1';
const DESKTOP_SAFARI_USER_AGENT =
	'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.4.1 Safari/605.1.15';

type ComposerMarkdownEditorComponent =
	(typeof import('../ComposerMarkdownEditor.svelte'))['default'];
type ParseComposerMarkdown =
	(typeof import('../composer-markdown-parser.js'))['parseComposerMarkdown'];

let MarkdownEditor: ComposerMarkdownEditorComponent;
let parseMarkdown: ParseComposerMarkdown;
const originalNavigatorDescriptors = new Map<string, PropertyDescriptor | undefined>();

function stubNavigatorProperty(name: string, value: string | number): void {
	if (!originalNavigatorDescriptors.has(name)) {
		originalNavigatorDescriptors.set(name, Object.getOwnPropertyDescriptor(window.navigator, name));
	}
	Object.defineProperty(window.navigator, name, { value, configurable: true });
}

function applyIPadNavigator(): void {
	stubNavigatorProperty('userAgent', IPAD_USER_AGENT);
	stubNavigatorProperty('vendor', 'Apple Computer, Inc.');
	stubNavigatorProperty('maxTouchPoints', 5);
	stubNavigatorProperty('platform', 'MacIntel');
}

beforeAll(async () => {
	applyIPadNavigator();
	MarkdownEditor = (await import('../ComposerMarkdownEditor.svelte')).default;
	parseMarkdown = (await import('../composer-markdown-parser.js')).parseComposerMarkdown;
});

beforeEach(() => {
	vi.useFakeTimers();
});

afterEach(() => {
	cleanup();
	vi.useRealTimers();
	vi.restoreAllMocks();
});

afterAll(() => {
	for (const [name, descriptor] of originalNavigatorDescriptors) {
		if (descriptor) Object.defineProperty(window.navigator, name, descriptor);
		else Reflect.deleteProperty(window.navigator, name);
	}
});

function mount(
	source: string,
	{
		readOnly = false,
		pendingSwitch = false,
		preferences = {},
		onCompletionKeydown = () => false,
	}: {
		readOnly?: boolean;
		pendingSwitch?: boolean;
		preferences?: Partial<Parameters<typeof resolveComposerKeydownAction>[1]>;
		onCompletionKeydown?: (event: KeyboardEvent) => boolean;
	} = {},
) {
	const parsed = parseMarkdown({ source })!;
	const onChange = vi.fn<(source: string) => void>();
	const onComposerKeydown = vi.fn();
	const onCompletionKeydownMock = vi.fn(onCompletionKeydown);
	const onSubmit = vi.fn();
	const onSteer = vi.fn();
	const mergedPreferences = {
		sendByShiftEnter: false,
		mobileSendKey: 'none' as const,
		steerWithCtrlEnter: true,
		isMobile: true,
		softKeyboardVisible: false,
		...preferences,
	};
	const rendered = render(MarkdownEditor, {
		...parsed,
		readOnly,
		pendingSwitch,
		snippetTrigger: ';;',
		onChange,
		onMention: vi.fn(),
		onSnippet: () => false,
		onSourceAction: vi.fn(),
		onComposerKeydown,
		onCompletionKeydown: onCompletionKeydownMock,
		onReady: vi.fn(),
		onLargePaste: vi.fn(),
		onMarkdownPaste: vi.fn(),
		onOverflow: vi.fn(),
	});
	const dom = screen.getByRole('textbox');
	const editor = (dom as TiptapEditorHTMLElement).editor!;
	onComposerKeydown.mockImplementation((event: KeyboardEvent) => {
		if (event.key !== 'Enter') return;
		const action = resolveComposerKeydownAction(event, mergedPreferences);
		if (action === 'newline') return;
		event.preventDefault();
		if (action === 'steer-preferred') onSteer();
		else onSubmit();
	});
	return {
		...rendered,
		editor,
		view: editor.view,
		onChange,
		onComposerKeydown,
		onCompletionKeydown: onCompletionKeydownMock,
		onSubmit,
		onSteer,
		dom,
	};
}

function createKeyEvent(
	init: KeyboardEventInit & { keyCode?: number; trusted?: boolean } = {},
): KeyboardEvent {
	const { trusted = true, ...eventInit } = init;
	const event = new KeyboardEvent('keydown', {
		key: 'Enter',
		keyCode: 13,
		bubbles: true,
		cancelable: true,
		...eventInit,
	});
	Object.defineProperty(event, 'isTrusted', { value: trusted, configurable: true });
	return event;
}

function pressKey(
	dom: HTMLElement,
	init: KeyboardEventInit & { keyCode?: number; trusted?: boolean },
): KeyboardEvent {
	const event = createKeyEvent(init);
	dom.dispatchEvent(event);
	return event;
}

function pressEnter(
	dom: HTMLElement,
	init: KeyboardEventInit & { keyCode?: number; trusted?: boolean } = {},
): KeyboardEvent {
	return pressKey(dom, init);
}

function dispatchCompositionEvent(
	dom: HTMLElement,
	type: 'compositionstart' | 'compositionend',
	data?: string,
	cancelable = false,
): void {
	const event = new CompositionEvent(type, { bubbles: true, cancelable });
	if (data !== undefined) Object.defineProperty(event, 'data', { value: data });
	dom.dispatchEvent(event);
}

function endComposition(dom: HTMLElement): void {
	dispatchCompositionEvent(dom, 'compositionstart');
	dispatchCompositionEvent(dom, 'compositionend');
}

function hardBreakCount(view: EditorView): number {
	let count = 0;
	view.state.doc.descendants((node) => {
		if (node.type.name === 'hardBreak') count += 1;
	});
	return count;
}

describe('ComposerMarkdownEditor on iPad WebKit', () => {
	it('flushes pending DOM edits before completion and composer keydown handlers so edits are not dropped', () => {
		const order: string[] = [];
		let textAtCompletion = '';
		const { editor, view, dom, onComposerKeydown, onSubmit, onSteer, onChange } = mount('Draft', {
			preferences: { isMobile: true, mobileSendKey: 'enter' },
			onCompletionKeydown: () => {
				order.push('completionKeydown');
				textAtCompletion = editor.state.doc.textContent;
				return false;
			},
		});
		const submitLogic = onComposerKeydown.getMockImplementation()!;
		let textAtComposerKeydown = '';
		onComposerKeydown.mockImplementation((event: KeyboardEvent) => {
			order.push('composerKeydown');
			textAtComposerKeydown = editor.state.doc.textContent;
			submitLogic(event);
		});

		const domObserver = (view as unknown as { domObserver: { forceFlush: () => void } })
			.domObserver;
		const originalFlush = domObserver.forceFlush.bind(domObserver);
		const forceFlush = vi.spyOn(domObserver, 'forceFlush').mockImplementation(() => {
			order.push('forceFlush');
			originalFlush();
			view.dispatch(view.state.tr.insertText(' corrected', view.state.doc.content.size - 1));
		});

		const event = pressEnter(dom);

		expect(forceFlush).toHaveBeenCalledOnce();
		expect(order).toEqual(['forceFlush', 'completionKeydown', 'composerKeydown']);
		expect(textAtCompletion).toBe('Draft corrected');
		expect(textAtComposerKeydown).toBe('Draft corrected');
		expect(event.defaultPrevented).toBe(true);
		expect(onComposerKeydown).toHaveBeenCalledOnce();
		expect(onSubmit).toHaveBeenCalledOnce();
		expect(onSteer).not.toHaveBeenCalled();
		expect(onChange).toHaveBeenLastCalledWith('Draft corrected');
		expect(hardBreakCount(view)).toBe(0);

		vi.advanceTimersByTime(1_000);

		expect(onSubmit).toHaveBeenCalledOnce();
		expect(onComposerKeydown).toHaveBeenCalledOnce();
		expect(hardBreakCount(view)).toBe(0);
		expect(order).toEqual(['forceFlush', 'completionKeydown', 'composerKeydown']);
	});

	it('keeps Enter and Shift+Enter on iPad mobile as newlines by default (mobileSendKey none)', () => {
		const { dom, onComposerKeydown, onSubmit, onChange } = mount('Draft', {
			preferences: { isMobile: true, mobileSendKey: 'none', sendByShiftEnter: true },
		});

		pressEnter(dom);
		vi.advanceTimersByTime(250);
		expect(onComposerKeydown).toHaveBeenCalledOnce();
		expect(onSubmit).not.toHaveBeenCalled();
		expect(onChange).toHaveBeenCalledOnce();
		const afterFirst = onChange.mock.lastCall?.[0];

		pressEnter(dom, { shiftKey: true });
		vi.advanceTimersByTime(250);
		expect(onComposerKeydown).toHaveBeenCalledTimes(2);
		expect(onSubmit).not.toHaveBeenCalled();
		expect(onChange.mock.calls.length).toBeGreaterThan(1);
		expect(onChange.mock.lastCall?.[0]).not.toBe(afterFirst);
	});

	it('submits trusted Shift+Enter on iPad mobile hardware keyboard for shift-enter', () => {
		const { view, dom, onSubmit, onComposerKeydown } = mount('Draft', {
			preferences: { isMobile: true, mobileSendKey: 'shift-enter', softKeyboardVisible: false },
		});

		const event = pressEnter(dom, { shiftKey: true });

		expect(event.defaultPrevented).toBe(true);
		expect(onSubmit).toHaveBeenCalledOnce();
		expect(onComposerKeydown).toHaveBeenCalledOnce();
		expect(hardBreakCount(view)).toBe(0);
	});

	it('submits trusted Enter on iPad desktop layout with hardware keyboard instead of forcing newline', () => {
		const { view, dom, onSubmit, onComposerKeydown } = mount('Draft', {
			preferences: { isMobile: false, sendByShiftEnter: false, mobileSendKey: 'shift-enter' },
		});

		const event = pressEnter(dom, { shiftKey: false });
		expect(event.defaultPrevented).toBe(true);
		expect(onSubmit).toHaveBeenCalledOnce();
		expect(onComposerKeydown).toHaveBeenCalledOnce();
		expect(hardBreakCount(view)).toBe(0);
		vi.advanceTimersByTime(1_000);
		expect(hardBreakCount(view)).toBe(0);
	});

	it('falls back to handleKeyDown once when trusted Enter omits keyCode (keyCode 0)', () => {
		const { view, dom, onSubmit, onComposerKeydown } = mount('Draft', {
			preferences: { isMobile: true, mobileSendKey: 'enter' },
		});

		const event = pressEnter(dom, { keyCode: 0 });

		expect(event.defaultPrevented).toBe(true);
		expect(onSubmit).toHaveBeenCalledOnce();
		expect(onComposerKeydown).toHaveBeenCalledOnce();
		vi.advanceTimersByTime(1_000);
		expect(hardBreakCount(view)).toBe(0);
		expect(onSubmit).toHaveBeenCalledOnce();
	});

	it('routes Cmd+Enter on iPad through handleKeyDown to steer or submit without a newline', () => {
		const steering = mount('Draft', { preferences: { isMobile: true, steerWithCtrlEnter: true } });
		const steerEvent = pressEnter(steering.dom, { metaKey: true });
		expect(steerEvent.defaultPrevented).toBe(true);
		expect(steering.onSteer).toHaveBeenCalledOnce();
		expect(steering.onSubmit).not.toHaveBeenCalled();
		expect(steering.onComposerKeydown).toHaveBeenCalledOnce();
		expect(hardBreakCount(steering.view)).toBe(0);
		cleanup();

		const submitting = mount('Draft', {
			preferences: { isMobile: true, steerWithCtrlEnter: false },
		});
		const submitEvent = pressEnter(submitting.dom, { metaKey: true });
		expect(submitEvent.defaultPrevented).toBe(true);
		expect(submitting.onSubmit).toHaveBeenCalledOnce();
		expect(submitting.onSteer).not.toHaveBeenCalled();
		expect(submitting.onComposerKeydown).toHaveBeenCalledOnce();
		expect(hardBreakCount(submitting.view)).toBe(0);
	});

	it('handles compositionend -> confirming Enter -> immediate newline Enter within 500ms via replay', () => {
		const { view, dom, onSubmit, onComposerKeydown } = mount('Draft', {
			preferences: { isMobile: true, mobileSendKey: 'none' },
		});

		endComposition(dom);
		vi.advanceTimersByTime(100);
		const confirming = pressEnter(dom);
		expect(confirming.defaultPrevented).toBe(false);
		expect(onComposerKeydown).not.toHaveBeenCalled();
		expect(onSubmit).not.toHaveBeenCalled();
		expect(hardBreakCount(view)).toBe(0);

		vi.advanceTimersByTime(50);
		pressEnter(dom);
		expect(onComposerKeydown).toHaveBeenCalledOnce();
		expect(onSubmit).not.toHaveBeenCalled();

		vi.advanceTimersByTime(300);
		expect(hardBreakCount(view)).toBe(1);
		expect(onSubmit).not.toHaveBeenCalled();
		expect(onComposerKeydown).toHaveBeenCalledOnce();
	});

	it.each([
		{ steerWithCtrlEnter: true, steers: true },
		{ steerWithCtrlEnter: false, steers: false },
	])(
		'handles compositionend -> confirming Enter -> immediate Cmd+Enter within 500ms (steers: $steers)',
		({ steerWithCtrlEnter, steers }) => {
			const { view, dom, onSubmit, onSteer, onComposerKeydown } = mount('Draft', {
				preferences: { isMobile: true, mobileSendKey: 'none', steerWithCtrlEnter },
			});

			endComposition(dom);
			vi.advanceTimersByTime(100);
			pressEnter(dom);
			expect(onSubmit).not.toHaveBeenCalled();
			expect(onSteer).not.toHaveBeenCalled();

			vi.advanceTimersByTime(50);
			const cmdEnter = pressEnter(dom, { metaKey: true });

			expect(cmdEnter.defaultPrevented).toBe(true);
			expect(onSteer).toHaveBeenCalledTimes(steers ? 1 : 0);
			expect(onSubmit).toHaveBeenCalledTimes(steers ? 0 : 1);
			expect(onComposerKeydown).toHaveBeenCalledOnce();
			expect(hardBreakCount(view)).toBe(0);
		},
	);

	it('handles compositionend -> Enter(229) -> immediate Enter (keyCode 13) within 500ms by submitting', () => {
		const { dom, onSubmit, onComposerKeydown } = mount('Draft', {
			preferences: { isMobile: true, mobileSendKey: 'enter' },
		});

		endComposition(dom);
		vi.advanceTimersByTime(50);
		const enter229 = pressEnter(dom, { keyCode: 229 });
		vi.advanceTimersByTime(30);
		const enter13 = pressEnter(dom, { keyCode: 13 });

		expect(enter229.defaultPrevented).toBe(false);
		expect(enter13.defaultPrevented).toBe(true);
		expect(onSubmit).toHaveBeenCalledOnce();
		expect(onComposerKeydown).toHaveBeenCalledOnce();
	});

	it('lets newline Enter replay run after compositionend -> Enter(229) within 500ms', () => {
		const { view, dom, onSubmit, onComposerKeydown } = mount('Draft', {
			preferences: { isMobile: true, mobileSendKey: 'none' },
		});

		endComposition(dom);
		vi.advanceTimersByTime(50);
		pressEnter(dom, { keyCode: 229 });
		vi.advanceTimersByTime(30);
		pressEnter(dom, { keyCode: 13 });

		expect(onComposerKeydown).toHaveBeenCalledOnce();
		expect(onSubmit).not.toHaveBeenCalled();
		vi.advanceTimersByTime(300);
		expect(hardBreakCount(view)).toBe(1);
	});

	it('handles compositionend -> Enter(229) -> Shift -> Shift+Enter within 500ms by submitting', () => {
		const { view, dom, onSubmit } = mount('Draft', {
			preferences: { isMobile: true, mobileSendKey: 'shift-enter' },
		});

		endComposition(dom);
		vi.advanceTimersByTime(50);
		pressEnter(dom, { keyCode: 229 });
		vi.advanceTimersByTime(20);
		pressKey(dom, { key: 'Shift', keyCode: 16 });
		vi.advanceTimersByTime(30);
		const shiftEnter = pressEnter(dom, { shiftKey: true });

		expect(shiftEnter.defaultPrevented).toBe(true);
		expect(onSubmit).toHaveBeenCalledOnce();
		expect(hardBreakCount(view)).toBe(0);
	});

	it('handles compositionend -> non-Enter key a -> submit Enter within 500ms by submitting', () => {
		const { dom, onSubmit } = mount('Draft', {
			preferences: { isMobile: true, mobileSendKey: 'enter' },
		});

		endComposition(dom);
		vi.advanceTimersByTime(50);
		pressKey(dom, { key: 'a', keyCode: 65 });
		vi.advanceTimersByTime(50);
		const enter = pressEnter(dom);

		expect(enter.defaultPrevented).toBe(true);
		expect(onSubmit).toHaveBeenCalledOnce();
	});

	it('allows Enter to submit once 500ms have elapsed after compositionend', () => {
		const { dom, onSubmit } = mount('Draft', {
			preferences: { isMobile: true, mobileSendKey: 'enter' },
		});

		endComposition(dom);
		vi.advanceTimersByTime(600);
		pressEnter(dom);

		expect(onSubmit).toHaveBeenCalledOnce();
	});

	it('never submits during active IME composition or keyCode 229 on iPad', () => {
		const { dom, onSubmit, onComposerKeydown } = mount('Draft', {
			preferences: { isMobile: true, mobileSendKey: 'enter' },
		});

		pressEnter(dom, { isComposing: true, keyCode: 13 });
		pressEnter(dom, { key: 'Enter', keyCode: 229 });
		vi.advanceTimersByTime(1_000);

		expect(onSubmit).not.toHaveBeenCalled();
		expect(onComposerKeydown).not.toHaveBeenCalled();
	});

	it('blocks trusted Enter while view.composing is true even when event.isComposing is false', () => {
		const { view, dom, onSubmit, onSteer, onComposerKeydown, onCompletionKeydown, onChange } =
			mount('Draft', {
				preferences: { isMobile: true, mobileSendKey: 'enter' },
			});

		dispatchCompositionEvent(dom, 'compositionstart');
		expect(view.composing).toBe(true);

		const event = pressEnter(dom, { keyCode: 13, isComposing: false });

		expect(event.defaultPrevented).toBe(false);
		expect(onCompletionKeydown).not.toHaveBeenCalled();
		expect(onComposerKeydown).not.toHaveBeenCalled();
		expect(onSubmit).not.toHaveBeenCalled();
		expect(onSteer).not.toHaveBeenCalled();
		expect(onChange).not.toHaveBeenCalled();
		expect(hardBreakCount(view)).toBe(0);
		expect(view.state.doc.textContent).toBe('Draft');

		dom.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true }));
	});

	it('keeps untrusted replayed Enter on iPad as a newline without submitting', () => {
		const { view, dom, onSubmit, onComposerKeydown } = mount('Draft', {
			preferences: { isMobile: true, mobileSendKey: 'enter' },
		});

		pressEnter(dom, { trusted: false, shiftKey: true });
		vi.advanceTimersByTime(1_000);

		expect(onSubmit).not.toHaveBeenCalled();
		expect(onComposerKeydown).not.toHaveBeenCalled();
		expect(hardBreakCount(view)).toBe(1);
	});

	it('consumes readOnly Enter on iPad before newline or submission', () => {
		const { view, dom, onSubmit, onComposerKeydown } = mount('Draft', {
			readOnly: true,
			preferences: { isMobile: true, mobileSendKey: 'enter' },
		});

		const event = pressEnter(dom);

		expect(event.defaultPrevented).toBe(true);
		expect(onSubmit).not.toHaveBeenCalled();
		expect(onComposerKeydown).not.toHaveBeenCalled();
		expect(hardBreakCount(view)).toBe(0);
	});

	it('lets completion menus consume trusted Enter on iPad before composer handling', () => {
		const onCompletionKeydown = vi.fn((event: KeyboardEvent) => {
			event.preventDefault();
			return true;
		});
		const { view, dom, onSubmit, onComposerKeydown } = mount('Draft', {
			preferences: { isMobile: true, mobileSendKey: 'enter' },
			onCompletionKeydown,
		});

		const event = pressEnter(dom);

		expect(event.defaultPrevented).toBe(true);
		expect(onCompletionKeydown).toHaveBeenCalledOnce();
		expect(onComposerKeydown).not.toHaveBeenCalled();
		expect(onSubmit).not.toHaveBeenCalled();
		expect(hardBreakCount(view)).toBe(0);
	});
});

describe('desktop-UA Apple WebKit maxTouchPoints fallback', () => {
	afterEach(() => {
		applyIPadNavigator();
	});

	it('treats desktop-UA iPadOS Safari with maxTouchPoints 5 as touch WebKit and submits Enter early', () => {
		stubNavigatorProperty('userAgent', DESKTOP_SAFARI_USER_AGENT);
		stubNavigatorProperty('vendor', 'Apple Computer, Inc.');
		stubNavigatorProperty('maxTouchPoints', 5);
		stubNavigatorProperty('platform', 'MacIntel');
		expect(DESKTOP_SAFARI_USER_AGENT).not.toContain('Mobile/');
		expect(isAppleTouchWebKit()).toBe(true);

		const { dom, view, onComposerKeydown, onSubmit } = mount('Draft', {
			preferences: { isMobile: false, sendByShiftEnter: false },
		});
		applyIPadNavigator();

		const directEvent = createKeyEvent();
		const intercepted = view.props.handleDOMEvents?.keydown?.(view, directEvent);
		expect(intercepted).toBe(true);
		expect(onSubmit).toHaveBeenCalledOnce();
		expect(onComposerKeydown).toHaveBeenCalledOnce();

		const domEvent = pressEnter(dom);
		expect(domEvent.defaultPrevented).toBe(true);
		expect(onSubmit).toHaveBeenCalledTimes(2);
		expect(onComposerKeydown).toHaveBeenCalledTimes(2);
		expect(hardBreakCount(view)).toBe(0);
		vi.advanceTimersByTime(1_000);
		expect(hardBreakCount(view)).toBe(0);
		expect(onSubmit).toHaveBeenCalledTimes(2);
	});

	it('treats desktop-UA macOS Safari with maxTouchPoints 0 as non-touch and stays on handleKeyDown', () => {
		stubNavigatorProperty('userAgent', DESKTOP_SAFARI_USER_AGENT);
		stubNavigatorProperty('vendor', 'Apple Computer, Inc.');
		stubNavigatorProperty('maxTouchPoints', 0);
		stubNavigatorProperty('platform', 'MacIntel');
		expect(isAppleTouchWebKit()).toBe(false);

		const { view, onComposerKeydown, onSubmit, onCompletionKeydown } = mount('Draft', {
			preferences: { isMobile: false, sendByShiftEnter: true },
		});
		applyIPadNavigator();

		const domKeydown = view.props.handleDOMEvents?.keydown;
		const newlineEvent = createKeyEvent({ keyCode: 13 });
		const handledByDom = domKeydown?.(view, newlineEvent);

		expect(handledByDom).toBe(false);
		expect(onCompletionKeydown).not.toHaveBeenCalled();
		expect(onComposerKeydown).not.toHaveBeenCalled();
		expect(onSubmit).not.toHaveBeenCalled();

		view.someProp('handleKeyDown', (handler) => handler(view, newlineEvent));
		expect(onComposerKeydown).toHaveBeenCalledOnce();
		expect(onComposerKeydown.mock.calls[0]?.[0]).toBe(newlineEvent);
		expect(onComposerKeydown.mock.calls[0]?.[0].isTrusted).toBe(true);
		expect(onSubmit).not.toHaveBeenCalled();
		expect(hardBreakCount(view)).toBe(1);

		const shiftEnterEvent = createKeyEvent({ keyCode: 13, shiftKey: true });
		const shiftHandledByDom = domKeydown?.(view, shiftEnterEvent);
		expect(shiftHandledByDom).toBe(false);
		expect(onSubmit).not.toHaveBeenCalled();
		view.someProp('handleKeyDown', (handler) => handler(view, shiftEnterEvent));
		expect(onSubmit).toHaveBeenCalledOnce();
	});
});

describe('ComposerMarkdownEditor in-place swap cleanup', () => {
	const emptyDoc = { type: 'doc', content: [{ type: 'paragraph' }] };

	it('cancels a pending iOS newline fallback timer so it cannot fire into the next document', async () => {
		const { view, dom, onChange, onComposerKeydown, rerender } = mount('Draft', {
			preferences: { isMobile: false, sendByShiftEnter: true, mobileSendKey: 'none' },
		});

		pressEnter(dom, { keyCode: 13, shiftKey: false });
		const input = (
			view as unknown as {
				input: { lastIOSEnter: number; lastIOSEnterFallbackTimeout: number | null };
			}
		).input;
		expect(input.lastIOSEnter).not.toBe(0);

		vi.advanceTimersByTime(50);
		await rerender({ document: emptyDoc, sources: [''], selection: 1 });
		vi.advanceTimersByTime(500);
		await Promise.resolve();

		expect(hardBreakCount(view)).toBe(0);
		expect(view.state.doc.textContent).toBe('');
		expect(dom.textContent).toBe('');
		expect(onChange).not.toHaveBeenCalled();
		expect(onComposerKeydown).toHaveBeenCalledTimes(1);
		expect(input.lastIOSEnter).toBe(0);
		expect(input.lastIOSEnterFallbackTimeout).toBe(-1);
	});

	it('clears active composition state and timers before swapping documents', async () => {
		const { view, dom, onChange, rerender } = mount('Draft', {
			preferences: { isMobile: true, mobileSendKey: 'enter' },
		});

		dispatchCompositionEvent(dom, 'compositionstart');
		expect(view.composing).toBe(true);
		view.dispatch(view.state.tr.insertText('compose', 1).setMeta('composition', 1));
		expect(view.state.doc.textContent).toContain('compose');

		const compositionTimer = vi.fn();
		const flushTimer = vi.fn();
		const input = (
			view as unknown as {
				input: { composingTimeout: number; compositionID: number };
				domObserver: { queue: unknown[]; flushingSoon: number };
			}
		).input;
		const domObserver = (
			view as unknown as { domObserver: { queue: unknown[]; flushingSoon: number } }
		).domObserver;
		const prevCompositionId = input.compositionID;
		input.composingTimeout = setTimeout(compositionTimer, 20) as unknown as number;
		domObserver.queue.push({ type: 'characterData' } as unknown as MutationRecord);
		domObserver.flushingSoon = setTimeout(flushTimer, 20);
		onChange.mockClear();

		await rerender({ document: emptyDoc, sources: [''], selection: 1 });
		vi.advanceTimersByTime(300);
		await Promise.resolve();

		expect(view.composing).toBe(false);
		expect(compositionTimer).not.toHaveBeenCalled();
		expect(flushTimer).not.toHaveBeenCalled();
		expect(domObserver.queue.length).toBe(0);
		expect(domObserver.flushingSoon).toBe(-1);
		expect(input.compositionID).toBeGreaterThan(prevCompositionId);
		expect(view.state.doc.textContent).toBe('');
		expect(dom.textContent).toBe('');
		expect(onChange).not.toHaveBeenCalled();
	});

	it.each([0, 600])(
		'keeps Apple confirming-Enter suppression after a late foreign compositionend (next Enter after %ims)',
		async (nextEnterDelay) => {
			const { view, dom, onSubmit, onComposerKeydown, rerender } = mount('Alpha', {
				preferences: { isMobile: true, mobileSendKey: 'enter' },
			});

			dom.focus();
			dispatchCompositionEvent(dom, 'compositionstart');
			expect(view.composing).toBe(true);

			const beta = parseMarkdown({ source: 'Beta' })!;
			await rerender({
				document: beta.document,
				sources: beta.sources,
				selection: 1,
			});
			expect(dom.textContent).toBe('Beta');

			const lateEnd = new CompositionEvent('compositionend', {
				bubbles: true,
				cancelable: true,
			});
			Object.defineProperty(lateEnd, 'data', { value: 'A_ONLY' });
			dom.dispatchEvent(lateEnd);

			expect(view.composing).toBe(false);
			expect(dom.textContent).toBe('Beta');

			vi.advanceTimersByTime(50);
			pressEnter(dom, { keyCode: 13, trusted: true });
			expect(onSubmit).not.toHaveBeenCalled();
			expect(onComposerKeydown).not.toHaveBeenCalled();

			if (nextEnterDelay > 0) vi.advanceTimersByTime(nextEnterDelay);
			pressEnter(dom, { keyCode: 13, trusted: true });
			expect(onSubmit).toHaveBeenCalledTimes(1);
			expect(onComposerKeydown).toHaveBeenCalledTimes(1);

			vi.advanceTimersByTime(1_000);
			expect(onSubmit).toHaveBeenCalledTimes(1);
			expect(hardBreakCount(view)).toBe(0);
		},
	);
});

describe('ComposerMarkdownEditor in-place swap Enter guard continuity', () => {
	const placeholderDoc = { type: 'doc', content: [{ type: 'paragraph' }] };

	it('suppresses confirming Enter across placeholder-to-final swap after late foreign compositionend', async () => {
		const { view, dom, onSubmit, onComposerKeydown, rerender } = mount('Alpha', {
			preferences: { isMobile: true, mobileSendKey: 'enter' },
		});

		dom.focus();
		dispatchCompositionEvent(dom, 'compositionstart');
		expect(view.composing).toBe(true);

		await rerender({
			document: placeholderDoc,
			sources: [''],
			selection: 1,
			pendingSwitch: true,
		});

		dispatchCompositionEvent(dom, 'compositionend', 'A_ONLY', true);
		expect(view.composing).toBe(false);

		vi.advanceTimersByTime(20);
		const beta = parseMarkdown({ source: 'Beta' })!;
		await rerender({
			document: beta.document,
			sources: beta.sources,
			selection: 1,
			pendingSwitch: false,
		});
		expect(dom.textContent).toBe('Beta');

		vi.advanceTimersByTime(40);
		pressEnter(dom, { keyCode: 13, trusted: true });
		expect(onSubmit).not.toHaveBeenCalled();
		expect(onComposerKeydown).not.toHaveBeenCalled();

		pressEnter(dom, { keyCode: 13, trusted: true });
		expect(onSubmit).toHaveBeenCalledTimes(1);
		expect(onComposerKeydown).toHaveBeenCalledTimes(1);

		vi.advanceTimersByTime(1_000);
		expect(onSubmit).toHaveBeenCalledTimes(1);
	});

	it('suppresses confirming Enter after B own IME commit across a post-compositionend document apply', async () => {
		const { view, dom, onSubmit, onComposerKeydown, rerender } = mount('', {
			pendingSwitch: true,
			preferences: { isMobile: true, mobileSendKey: 'enter' },
		});

		dom.focus();
		dispatchCompositionEvent(dom, 'compositionstart');
		expect(view.composing).toBe(true);

		const paragraph = dom.querySelector('p')!;
		paragraph.textContent = 'ka';
		await Promise.resolve();
		const parsed = parseMarkdown({ source: 'Beta ka' })!;

		vi.advanceTimersByTime(10);
		dispatchCompositionEvent(dom, 'compositionend', 'ka', true);
		expect(view.composing).toBe(false);

		vi.advanceTimersByTime(10);
		await rerender({
			document: parsed.document,
			sources: parsed.sources,
			selection: 1,
			pendingSwitch: false,
		});
		expect(dom.textContent).toBe('Beta ka');

		vi.advanceTimersByTime(40);
		pressEnter(dom, { keyCode: 13, trusted: true });
		expect(onSubmit).not.toHaveBeenCalled();
		expect(onComposerKeydown).not.toHaveBeenCalled();

		pressEnter(dom, { keyCode: 13, trusted: true });
		expect(onSubmit).toHaveBeenCalledTimes(1);
		expect(onComposerKeydown).toHaveBeenCalledTimes(1);

		vi.advanceTimersByTime(1_000);
		expect(onSubmit).toHaveBeenCalledTimes(1);
		expect(hardBreakCount(view)).toBe(0);
	});
});
