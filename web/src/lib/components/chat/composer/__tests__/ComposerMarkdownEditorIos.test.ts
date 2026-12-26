import { cleanup, render, screen } from '@testing-library/svelte';
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import type { TiptapEditorHTMLElement } from '@tiptap/core';
import type { EditorView } from '@tiptap/pm/view';
import { resolveComposerKeydownAction } from '$lib/chat/composer/composer-shortcuts.js';

const IPAD_USER_AGENT =
	'Mozilla/5.0 (iPad; CPU OS 17_4 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.4 Mobile/15E148 Safari/604.1';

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

beforeAll(async () => {
	stubNavigatorProperty('userAgent', IPAD_USER_AGENT);
	stubNavigatorProperty('vendor', 'Apple Computer, Inc.');
	stubNavigatorProperty('maxTouchPoints', 5);
	stubNavigatorProperty('platform', 'MacIntel');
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
		preferences = {},
		onCompletionKeydown = () => false,
	}: {
		readOnly?: boolean;
		preferences?: Partial<Parameters<typeof resolveComposerKeydownAction>[1]>;
		onCompletionKeydown?: (event: KeyboardEvent) => boolean;
	} = {},
) {
	const parsed = parseMarkdown({ source })!;
	const onChange = vi.fn<(source: string) => void>();
	const onComposerKeydown = vi.fn();
	const onSubmit = vi.fn();
	const onSteer = vi.fn();
	const mergedPreferences = {
		sendByShiftEnter: false,
		mobileSendByShiftEnter: true,
		steerWithCtrlEnter: true,
		isMobile: true,
		softKeyboardVisible: false,
		...preferences,
	};
	render(MarkdownEditor, {
		...parsed,
		readOnly,
		snippetTrigger: ';;',
		onChange,
		onMention: vi.fn(),
		onSnippet: () => false,
		onSourceAction: vi.fn(),
		onComposerKeydown,
		onCompletionKeydown: vi.fn(onCompletionKeydown),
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
	return { editor, view: editor.view, onChange, onComposerKeydown, onSubmit, onSteer, dom };
}

function pressEnter(
	dom: HTMLElement,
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
	dom.dispatchEvent(event);
	return event;
}

function hardBreakCount(view: EditorView): number {
	let count = 0;
	view.state.doc.descendants((node) => {
		if (node.type.name === 'hardBreak') count += 1;
	});
	return count;
}

describe('ComposerMarkdownEditor on iPad WebKit', () => {
	it('submits trusted Enter on iPad mobile layout when Enter-to-send is enabled without inserting a newline', () => {
		const { view, dom, onComposerKeydown, onSubmit, onSteer, onChange } = mount('Draft', {
			preferences: { isMobile: true, mobileSendByShiftEnter: false },
		});
		const domObserver = (view as unknown as { domObserver: { forceFlush: () => void } })
			.domObserver;
		const forceFlush = vi.spyOn(domObserver, 'forceFlush');

		const event = pressEnter(dom);

		expect(event.defaultPrevented).toBe(true);
		expect(onComposerKeydown).toHaveBeenCalledOnce();
		expect(onSubmit).toHaveBeenCalledOnce();
		expect(onSteer).not.toHaveBeenCalled();
		expect(forceFlush).toHaveBeenCalled();
		expect(hardBreakCount(view)).toBe(0);

		vi.advanceTimersByTime(1_000);

		expect(onSubmit).toHaveBeenCalledOnce();
		expect(onComposerKeydown).toHaveBeenCalledOnce();
		expect(hardBreakCount(view)).toBe(0);
		expect(onChange).not.toHaveBeenCalled();
	});

	it('submits trusted Shift+Enter on iPad mobile hardware keyboard by default', () => {
		const { view, dom, onSubmit, onComposerKeydown } = mount('Draft');

		const event = pressEnter(dom, { shiftKey: true });

		expect(event.defaultPrevented).toBe(true);
		expect(onSubmit).toHaveBeenCalledOnce();
		expect(onComposerKeydown).toHaveBeenCalledOnce();
		expect(hardBreakCount(view)).toBe(0);
	});

	it('submits trusted Enter on iPad desktop layout with hardware keyboard instead of forcing newline', () => {
		const { view, dom, onSubmit, onComposerKeydown } = mount('Draft', {
			preferences: { isMobile: false, sendByShiftEnter: false, mobileSendByShiftEnter: true },
		});

		const event = pressEnter(dom, { shiftKey: false });
		expect(event.defaultPrevented).toBe(true);
		expect(onSubmit).toHaveBeenCalledOnce();
		expect(onComposerKeydown).toHaveBeenCalledOnce();
		expect(hardBreakCount(view)).toBe(0);
		vi.advanceTimersByTime(1_000);
		expect(hardBreakCount(view)).toBe(0);
	});

	it('delivers newline Enter only once to onComposerKeydown and inserts one newline', () => {
		const { view, dom, onComposerKeydown, onSubmit } = mount('Draft', {
			preferences: { isMobile: true, mobileSendByShiftEnter: true },
		});

		pressEnter(dom, { shiftKey: false });
		expect(onComposerKeydown).toHaveBeenCalledOnce();
		expect(onSubmit).not.toHaveBeenCalled();

		vi.advanceTimersByTime(1_000);

		expect(onComposerKeydown).toHaveBeenCalledOnce();
		expect(onSubmit).not.toHaveBeenCalled();
		expect(hardBreakCount(view)).toBe(1);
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

	it('suppresses only the first Enter within 500ms after compositionend', () => {
		const { view, dom, onSubmit, onComposerKeydown } = mount('Draft', {
			preferences: { isMobile: true, mobileSendByShiftEnter: false },
		});

		dom.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true }));
		dom.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true }));
		vi.advanceTimersByTime(100);
		pressEnter(dom);
		expect(onComposerKeydown).not.toHaveBeenCalled();
		expect(onSubmit).not.toHaveBeenCalled();
		expect(hardBreakCount(view)).toBe(0);

		const secondEnter = pressEnter(dom);
		expect(secondEnter.defaultPrevented).toBe(true);
		expect(onComposerKeydown).toHaveBeenCalledOnce();
		expect(onSubmit).toHaveBeenCalledOnce();
	});

	it('allows Enter to submit once 500ms have elapsed after compositionend', () => {
		const { dom, onSubmit } = mount('Draft', {
			preferences: { isMobile: true, mobileSendByShiftEnter: false },
		});

		dom.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true }));
		dom.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true }));
		vi.advanceTimersByTime(600);
		pressEnter(dom);

		expect(onSubmit).toHaveBeenCalledOnce();
	});

	it('never submits during active IME composition or keyCode 229 on iPad', () => {
		const { dom, onSubmit, onComposerKeydown } = mount('Draft', {
			preferences: { isMobile: true, mobileSendByShiftEnter: false },
		});

		pressEnter(dom, { isComposing: true, keyCode: 13 });
		pressEnter(dom, { key: 'Process', keyCode: 229 });
		vi.advanceTimersByTime(1_000);

		expect(onSubmit).not.toHaveBeenCalled();
		expect(onComposerKeydown).not.toHaveBeenCalled();
	});

	it('keeps untrusted replayed Enter on iPad as a newline without submitting', () => {
		const { view, dom, onSubmit, onComposerKeydown } = mount('Draft', {
			preferences: { isMobile: true, mobileSendByShiftEnter: false },
		});

		pressEnter(dom, { trusted: false, shiftKey: true });
		vi.advanceTimersByTime(1_000);

		expect(onSubmit).not.toHaveBeenCalled();
		expect(onComposerKeydown).not.toHaveBeenCalled();
		expect(hardBreakCount(view)).toBe(1);
	});

	it('consumes readOnly Enter on iPad before newline or submission', () => {
		const { view, dom, onSubmit, onComposerKeydown } = mount('Draft', { readOnly: true });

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
			preferences: { isMobile: true, mobileSendByShiftEnter: false },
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
