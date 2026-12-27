import { cleanup, render, screen } from '@testing-library/svelte';
import { afterAll, afterEach, beforeAll, describe, expect, it, vi } from 'vitest';
import type { TiptapEditorHTMLElement } from '@tiptap/core';

const CHROME_ANDROID_USER_AGENT =
	'Mozilla/5.0 (Linux; Android 14; Pixel 8 Pro) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/125.0.0.0 Mobile Safari/537.36';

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
	stubNavigatorProperty('userAgent', CHROME_ANDROID_USER_AGENT);
	stubNavigatorProperty('vendor', 'Google Inc.');
	stubNavigatorProperty('maxTouchPoints', 5);
	stubNavigatorProperty('platform', 'Linux armv8l');
	MarkdownEditor = (await import('../ComposerMarkdownEditor.svelte')).default;
	parseMarkdown = (await import('../composer-markdown-parser.js')).parseComposerMarkdown;
});

afterEach(() => {
	cleanup();
	vi.restoreAllMocks();
});

afterAll(() => {
	for (const [name, descriptor] of originalNavigatorDescriptors) {
		if (descriptor) Object.defineProperty(window.navigator, name, descriptor);
		else Reflect.deleteProperty(window.navigator, name);
	}
});

describe('ComposerMarkdownEditor on Chrome Android', () => {
	it.each([
		{ shiftKey: false, label: 'Enter' },
		{ shiftKey: true, label: 'Shift+Enter' },
	])(
		'leaves trusted keyCode 13 $label keydown to ProseMirror Android Chrome early return without invoking our iOS handler',
		({ shiftKey }) => {
			const parsed = parseMarkdown({ source: 'Draft' })!;
			const onComposerKeydown = vi.fn();
			const onCompletionKeydown = vi.fn(() => false);
			const onChange = vi.fn();
			render(MarkdownEditor, {
				...parsed,
				readOnly: false,
				snippetTrigger: ';;',
				onChange,
				onMention: vi.fn(),
				onSnippet: () => false,
				onSourceAction: vi.fn(),
				onComposerKeydown,
				onCompletionKeydown,
				onReady: vi.fn(),
				onLargePaste: vi.fn(),
				onMarkdownPaste: vi.fn(),
				onOverflow: vi.fn(),
			});
			const dom = screen.getByRole('textbox');
			const editor = (dom as TiptapEditorHTMLElement).editor!;
			const domObserver = (editor.view as unknown as { domObserver: { forceFlush: () => void } })
				.domObserver;
			const forceFlush = vi.spyOn(domObserver, 'forceFlush');
			const input = (editor.view as unknown as { input: { lastIOSEnter: number } }).input;

			const event = new KeyboardEvent('keydown', {
				key: 'Enter',
				keyCode: 13,
				shiftKey,
				bubbles: true,
				cancelable: true,
			});
			Object.defineProperty(event, 'isTrusted', { value: true });
			dom.dispatchEvent(event);

			expect(event.defaultPrevented).toBe(false);
			expect(onComposerKeydown).not.toHaveBeenCalled();
			expect(onCompletionKeydown).not.toHaveBeenCalled();
			expect(onChange).not.toHaveBeenCalled();
			expect(forceFlush).not.toHaveBeenCalled();
			expect(input.lastIOSEnter).toBe(0);
			expect(editor.state.doc.textContent).toBe('Draft');
		},
	);

	it('does not overwrite ProseMirror compositionEndedAt on keyCode 229 after compositionend', () => {
		const parsed = parseMarkdown({ source: 'Draft' })!;
		render(MarkdownEditor, {
			...parsed,
			readOnly: false,
			snippetTrigger: ';;',
			onChange: vi.fn(),
			onMention: vi.fn(),
			onSnippet: () => false,
			onSourceAction: vi.fn(),
			onComposerKeydown: vi.fn(),
			onCompletionKeydown: () => false,
			onReady: vi.fn(),
			onLargePaste: vi.fn(),
			onMarkdownPaste: vi.fn(),
			onOverflow: vi.fn(),
		});
		const dom = screen.getByRole('textbox');
		const editor = (dom as TiptapEditorHTMLElement).editor!;
		const input = (editor.view as unknown as { input: { compositionEndedAt: number } }).input;

		dom.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true }));
		dom.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true }));
		const endedAtAfterComposition = input.compositionEndedAt;
		expect(endedAtAfterComposition).toBeGreaterThan(0);
		expect(endedAtAfterComposition).not.toBe(-2e8);

		for (const key of ['Process', 'Enter']) {
			const event = new KeyboardEvent('keydown', {
				key,
				keyCode: 229,
				bubbles: true,
				cancelable: true,
			});
			Object.defineProperty(event, 'isTrusted', { value: true });
			dom.dispatchEvent(event);
		}

		expect(input.compositionEndedAt).toBe(endedAtAfterComposition);
		expect(input.compositionEndedAt).not.toBe(-2e8);
	});
});
