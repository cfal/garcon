import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { mount, tick, unmount, type Component } from 'svelte';
import { page } from '$app/state';
import { setAppShell, setNotifications } from '$lib/context';
import { AppShellStore } from '$lib/stores/app-shell.svelte.js';
import { createNotificationsStore } from '$lib/stores/notifications.svelte.js';
import { ChatSessionsStore } from '$lib/chat/sessions/chat-sessions.svelte.js';
import { ComposerState } from '$lib/chat/composer/composer.svelte.js';
import { ChatDraftStore } from '$lib/chat/composer/chat-draft-store.svelte.js';
import { createWorkspaceLayoutStore } from '$lib/workspace/workspace-layout.svelte.js';
import { reduceWorkspaceLayout } from '$lib/workspace/workspace-layout.svelte.js';
import { canonicalWorkspaceSnapshot } from '$lib/workspace/canonical-layout.js';
import type {
	ChatViewSurfaceId,
	WorkspaceLayoutSnapshot,
	WorkspaceWindowId,
} from '$lib/workspace/surface-types.js';
import type { ChatSessionRecord } from '$lib/chat/sessions/chat-session-types';
import { bindAppShellRoute } from '$lib/components/layout/app-shell-route-sync.svelte.js';
import { AppShellChatNavigationController } from '$lib/components/layout/app-shell-chat-navigation-controller.svelte.js';

import { afterEach, beforeAll, describe, expect, it, vi } from 'vitest';
import { loadComposerMarkdownEditor } from '../composer-markdown-editor-loader.js';
import type { ComposerCaretEndTarget } from '../prompt-composer-focus-delivery.svelte.js';
import { chatDraftStorageKey } from '$lib/utils/local-persistence.js';
import PromptComposerTestHost from './PromptComposerTestHost.svelte';
import {
	parseComposerMarkdownInWorker,
	serializeComposerMarkdownPasteInWorker,
} from '../composer-markdown-worker.js';
import {
	parseComposerMarkdown,
	serializeComposerMarkdownPaste,
} from '../composer-markdown-parser.js';
import type { Editor, TiptapEditorHTMLElement } from '@tiptap/core';
import { Selection, TextSelection } from '@tiptap/pm/state';
import { MarkdownManager } from '@tiptap/markdown';
import { composerMarkdownEditorExtensions } from '../composer-markdown-extensions.js';
import { configureComposerMarkdown } from '../composer-markdown.js';
import * as snippetsApi from '$lib/api/preamble-expansion';
import * as commandsApi from '$lib/api/commands.js';
import * as filesApi from '$lib/api/files.js';
import { localExecutor, remoteExecutor } from '$lib/executors/__tests__/fixtures.js';
import { NATIVE_KEYBOARD_EVENT } from '$lib/native/native-keyboard.js';
import {
	clearPendingComposerFocus,
	preserveComposerFocusOnMouseDown,
	restorePendingComposerFocusOnClick,
} from '$lib/components/layout/preserve-composer-focus.js';
async function openInsertWindow(label = 'Add to message'): Promise<void> {
	await fireEvent.click(screen.getByRole('button', { name: label }));
	const menuItem = screen.queryByRole('menuitem', { name: new RegExp(label) });
	if (menuItem) await fireEvent.click(menuItem);
}
interface RouteSyncStubState {
	sessions: ChatSessionsStore;
	composerState: ComposerState;
	chatDrafts: ChatDraftStore;
	workspace: {
		layout: { readonly snapshot: WorkspaceLayoutSnapshot };
		currentWindowId: WorkspaceWindowId;
		isMobile: boolean;
		composerAnchorSurfaceId: ChatViewSurfaceId | null;
	};
	workflows: { ownerReady: boolean };
	singletons: Record<string, never>;
}

const routeSyncOverride = vi.hoisted(() => ({
	current: null as unknown,
}));

vi.mock('$lib/context', async (importOriginal) => {
	const orig = await importOriginal<typeof import('$lib/context')>();
	const current = () => routeSyncOverride.current as RouteSyncStubState | null;
	return {
		...orig,
		getChatSessions: () => current()?.sessions ?? orig.getChatSessions(),
		getComposerState: () => current()?.composerState ?? orig.getComposerState(),
		getChatDrafts: () => current()?.chatDrafts ?? orig.getChatDrafts(),
		getWorkspaceCoordinator: () => current()?.workspace ?? orig.getWorkspaceCoordinator(),
		getWorkflowWorkspace: () => current()?.workflows ?? orig.getWorkflowWorkspace(),
		getSingletonSurfaces: () => current()?.singletons ?? orig.getSingletonSurfaces(),
	};
});

vi.mock('$lib/api/chats.js', async (importOriginal) => {
	const orig = await importOriginal<typeof import('$lib/api/chats.js')>();
	return {
		...orig,
		setLastSelectedChat: vi.fn(async (chatId: string | null) => ({
			success: true as const,
			lastSelectedChatId: chatId,
		})),
	};
});

vi.mock('../composer-markdown-worker.js', () => ({
	parseComposerMarkdownInWorker: vi.fn(),
	serializeComposerMarkdownPasteInWorker: vi.fn(async (request) =>
		serializeComposerMarkdownPaste(request),
	),
}));
vi.mock('$lib/api/preamble-expansion', async (importOriginal) => {
	const actual = await importOriginal<typeof snippetsApi>();
	return { ...actual, expandPreamble: vi.fn() };
});
const table = '| Check | Example |\n| --- | --- |\n| **Ready** | `a  b` |';
beforeAll(async () => {
	await loadComposerMarkdownEditor();
});
afterEach(() => {
	routeSyncOverride.current = null;
	cleanup();
	vi.clearAllMocks();
	delete window.__GARCON_NATIVE__;
});

function richEditor(target: HTMLElement) {
	const editor = (target as TiptapEditorHTMLElement).editor;
	if (!editor) throw new Error('Formatted editor is not mounted');
	return editor;
}

function selectMode(mode: 'source' | 'formatted') {
	return fireEvent.change(screen.getByTestId('composer-input-mode'), { target: { value: mode } });
}

async function pasteAndSettle(editor: HTMLElement, text: string) {
	const transfer = new DataTransfer();
	transfer.setData('text/plain', text);
	await fireEvent.paste(editor, { clipboardData: transfer });
	await act(() => new Promise((resolve) => setTimeout(resolve, 0)));
}

function expectEquivalentMarkdown(actual: string, expected: string) {
	const parsed = parseComposerMarkdown({ source: expected });
	expect(parsed).not.toBeNull();
	expect(parseComposerMarkdown({ source: actual })?.document).toEqual(parsed?.document);
}

async function formatted({
	selectedStatus = 'running',
	source = table,
	snippetTemplate = ' appended',
	testHostProps = {},
}: {
	selectedStatus?: 'running' | 'draft';
	source?: string;
	snippetTemplate?: string;
	testHostProps?: Record<string, unknown>;
} = {}) {
	vi.mocked(parseComposerMarkdownInWorker).mockResolvedValue(
		parseComposerMarkdown({ source, caret: source.length }),
	);
	const onsubmit = vi.fn();
	const onSteerPreferredSubmit = vi.fn();
	const rendered = render(PromptComposerTestHost, {
		selectedChatId: 'markdown-test',
		selectedStatus,
		snippetTemplate,
		onsubmit,
		onSteerPreferredSubmit,
		...testHostProps,
	});
	const textarea = screen.getByRole<HTMLTextAreaElement>('textbox');
	await fireEvent.input(textarea, { target: { value: source } });
	await selectMode('formatted');
	const editor = await screen.findByRole('textbox', { name: 'Formatted message' });
	return { ...rendered, textarea, editor, onsubmit, onSteerPreferredSubmit };
}

describe('formatted composer integration', () => {
	it('disables writing assistance on mount with an attached hardware keyboard', async () => {
		window.__GARCON_NATIVE__ = {
			version: 1,
			requestServerChooser() {},
			keyboard: {
				setSteerShortcutActive() {},
				environment: () => ({ hardwareConnected: true, softwareHeight: 0 }),
			},
		};
		const { editor } = await formatted({ source: 'Draft' });
		expect(editor.getAttribute('autocorrect')).toBe('off');
		expect(editor.getAttribute('autocapitalize')).toBe('none');
		expect(editor.getAttribute('spellcheck')).toBe('false');
		expect(editor.getAttribute('writingsuggestions')).toBe('false');
	});

	it('changes writing assistance only while a native hardware keyboard is connected', async () => {
		let update!: (connected: boolean) => void;
		window.__GARCON_NATIVE__ = { version: 1, requestServerChooser() {}, keyboard: {
			setSteerShortcutActive() {},
			subscribeEnvironment(listener) {
				update = hardwareConnected => listener({ hardwareConnected, softwareHeight: 0 });
				return () => {};
			},
		} };
		const { editor } = await formatted({ source: 'Draft' });
		const attributes = () =>
			['autocorrect', 'autocapitalize', 'spellcheck', 'writingsuggestions'].map(key => editor.getAttribute(key));
		const defaults = attributes();
		expect(editor.getAttribute('autocapitalize')).toBeNull();
		update(true);
		await waitFor(() => expect(attributes()).toEqual(['off', 'none', 'false', 'false']));
		update(false);
		await waitFor(() => expect(attributes()).toEqual(defaults));
	});

	it('routes native steering through ProseMirror', async () => {
		const setSteerShortcutActive = vi.fn();
		window.__GARCON_NATIVE__ = {
			version: 1,
			requestServerChooser() {},
			keyboard: { setSteerShortcutActive },
		};
		const { editor, onSteerPreferredSubmit } = await formatted({ source: 'Draft' });
		editor.focus();
		await waitFor(() => expect(setSteerShortcutActive).toHaveBeenLastCalledWith(true));
		window.dispatchEvent(new CustomEvent(NATIVE_KEYBOARD_EVENT, {
			detail: { action: 'steer-or-submit' },
		}));
		expect(onSteerPreferredSubmit).toHaveBeenCalledOnce();
	});

	it('resets native composition and activation on formatted mode switch', async () => {
		const setSteerShortcutActive = vi.fn();
		window.__GARCON_NATIVE__ = {
			version: 1,
			requestServerChooser() {},
			keyboard: { setSteerShortcutActive },
		};
		const { editor, textarea, onSteerPreferredSubmit } = await formatted({ source: 'Draft' });
		editor.focus();
		await fireEvent.compositionStart(editor);
		await waitFor(() => expect(setSteerShortcutActive).toHaveBeenLastCalledWith(false));
		await selectMode('source');
		await waitFor(() => expect(setSteerShortcutActive).toHaveBeenLastCalledWith(false));
		textarea.focus();
		await waitFor(() => expect(setSteerShortcutActive).toHaveBeenLastCalledWith(true));
		window.dispatchEvent(new CustomEvent(NATIVE_KEYBOARD_EVENT, {
			detail: { action: 'steer-or-submit' },
		}));
		expect(onSteerPreferredSubmit).toHaveBeenCalledOnce();
	});

	it('keeps native steering blocked through ProseMirror composition mutations', async () => {
		const setSteerShortcutActive = vi.fn();
		window.__GARCON_NATIVE__ = {
			version: 1,
			requestServerChooser() {},
			keyboard: { setSteerShortcutActive },
		};
		const { editor, textarea, onSteerPreferredSubmit } = await formatted({ source: 'Draft' });
		const compositionEnd = vi.fn();
		editor.addEventListener('compositionend', compositionEnd);
		editor.focus();
		await fireEvent.compositionStart(editor);
		await waitFor(() => expect(setSteerShortcutActive).toHaveBeenLastCalledWith(false));
		await act(() => richEditor(editor).commands.insertContent(' composed'));
		await waitFor(() => expect(textarea.value).toBe('Draft composed'));
		expect(compositionEnd).not.toHaveBeenCalled();
		expect(setSteerShortcutActive).toHaveBeenLastCalledWith(false);
		window.dispatchEvent(new CustomEvent(NATIVE_KEYBOARD_EVENT, {
			detail: { action: 'steer-or-submit' },
		}));
		expect(onSteerPreferredSubmit).not.toHaveBeenCalled();

		await fireEvent.compositionEnd(editor);
		await waitFor(() => expect(setSteerShortcutActive).toHaveBeenLastCalledWith(true));
		window.dispatchEvent(new CustomEvent(NATIVE_KEYBOARD_EVENT, {
			detail: { action: 'steer-or-submit' },
		}));
		expect(onSteerPreferredSubmit).toHaveBeenCalledOnce();
	});

	it('fits the source textarea when revealed, not on each formatted edit', async () => {
		const { editor, textarea } = await formatted({ source: 'Draft' });
		const layoutRead = vi.spyOn(textarea, 'getClientRects');
		Object.defineProperty(textarea, 'scrollHeight', { get: () => 96 });
		for (const word of [' one', ' two']) {
			await act(() => {
				richEditor(editor).commands.insertContent(word);
			});
		}
		expect(textarea.value).toBe('Draft one two');
		expect(layoutRead).not.toHaveBeenCalled();

		await selectMode('source');
		expect(screen.getByRole('textbox')).toBe(textarea);
		expect(textarea.style.height).toBe('96px');
		expect(layoutRead).toHaveBeenCalled();
	});

	it.each([
		'def f(*args):',
		'2*3*4',
		'## Plan\n- step one\n- step **two**',
		'for file in src/**/*.ts; do echo "x*y"; done\n'.repeat(800),
		'[destination]: https://example.test/resource',
	])('preserves raw pasted source through submission: %.60s', async (text) => {
		const { editor, textarea, onsubmit } = await formatted({ source: '' });
		vi.mocked(parseComposerMarkdownInWorker).mockImplementation(async (request) => parseComposerMarkdown(request));
		const transfer = new DataTransfer();
		transfer.setData('text/plain', text);
		await fireEvent.paste(editor, { clipboardData: transfer });
		await act(() => new Promise((resolve) => setTimeout(resolve, 0)));
		expect(textarea.value).toBe(text);
		expect(serializeComposerMarkdownPasteInWorker).not.toHaveBeenCalled();
		const expected = parseComposerMarkdown({ source: text });
		if (expected) expect(screen.getByRole('textbox', { name: 'Formatted message' }).isConnected).toBe(true);
		else expect(screen.queryByRole('textbox', { name: 'Formatted message' })).toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: 'Send message' }));
		expect(onsubmit).toHaveBeenCalledOnce();
		expect(textarea.value).toBe(text);
	});
	it('places the caret after a raw paste replacing the rich selection', async () => {
		const { editor, textarea } = await formatted({ source: 'before old after' });
		vi.mocked(parseComposerMarkdownInWorker).mockImplementation(async (request) => parseComposerMarkdown(request));
		richEditor(editor).commands.setTextSelection({ from: 8, to: 11 });
		const transfer = new DataTransfer();
		transfer.setData('text/plain', '**new**');
		await fireEvent.paste(editor, { clipboardData: transfer });
		await waitFor(() => expect(editor.querySelector('strong')?.textContent).toBe('new'));
		const rich = richEditor(screen.getByRole('textbox', { name: 'Formatted message' }));
		expect(textarea.value).toBe('before **new** after');
		expect(rich.state.selection.$from.parentOffset).toBe(10);
	});
	it('keeps raw paste and earlier edits undoable without remounting', async () => {
		const { editor, textarea } = await formatted({ source: 'before' });
		vi.mocked(parseComposerMarkdownInWorker).mockImplementation(async (request) => parseComposerMarkdown(request));
		const rich = richEditor(editor);
		rich.commands.insertContent(' typed');
		const transfer = new DataTransfer();
		transfer.setData('text/plain', ' **pasted**');
		await fireEvent.paste(editor, { clipboardData: transfer });
		await act(() => new Promise((resolve) => setTimeout(resolve, 0)));
		expect(screen.getByRole('textbox', { name: 'Formatted message' })).toBe(editor);
		expect(textarea.value).toBe('before typed **pasted**');
		expect(rich.commands.undo()).toBe(true);
		await waitFor(() => expect(textarea.value).toBe('before typed'));
		expect(rich.commands.undo()).toBe(true);
		await waitFor(() => expect(textarea.value).toBe('before'));
		expect(rich.commands.redo()).toBe(true);
		expect(rich.commands.redo()).toBe(true);
		await waitFor(() => expect(textarea.value).toBe('before typed **pasted**'));
	});
	it.each([
		'* one\n* two',
		'## Head ##',
	])('preserves Markdown content through repeated paste Undo/Redo: %.60s', async (source) => {
		const { editor, textarea } = await formatted({ source });
		vi.mocked(parseComposerMarkdownInWorker).mockImplementation(async (request) =>
			parseComposerMarkdown(request),
		);
		const rich = richEditor(editor);
		for (const text of [' first', ' second']) {
			await pasteAndSettle(editor, text);
		}
		const pasted = textarea.value;
		expect(rich.commands.undo()).toBe(true);
		expect(rich.commands.undo()).toBe(true);
		await waitFor(() => expectEquivalentMarkdown(textarea.value, source));
		expect(rich.commands.redo()).toBe(true);
		expect(rich.commands.redo()).toBe(true);
		await waitFor(() => expectEquivalentMarkdown(textarea.value, pasted));
	});
	it.each([
		'\\# Not heading\n\n1\\. not a list\n\n\\---',
		'> \\- not a nested list\n\n- item\n\n  \\# Not a heading',
		'- one\n\n+ two',
		'**Bold** [link](https://example.test/path)\n\n```ts\nconst text = `a  b`;\n```\n\n' + table,
	])('preserves restored blocks after replacing the entire draft: %.60s', async (source) => {
		const { editor, textarea } = await formatted({ source });
		vi.mocked(parseComposerMarkdownInWorker).mockImplementation(async (request) =>
			parseComposerMarkdown(request),
		);
		const rich = richEditor(editor);
		rich.commands.selectAll();
		await pasteAndSettle(editor, 'replacement');
		expect(textarea.value).toBe('replacement');
		expect(rich.commands.undo()).toBe(true);
		await waitFor(() => expectEquivalentMarkdown(textarea.value, source));
		expect(rich.commands.redo()).toBe(true);
		await waitFor(() => expect(textarea.value).toBe('replacement'));
	});
	it.each([false, true])(
		'keeps pasted content through interleaved edit history (second paste=%s)',
		async (secondPaste) => {
			const source = secondPaste ? 'Intro\n\nlast' : 'Intro';
			const { editor, textarea } = await formatted({ source });
			vi.mocked(parseComposerMarkdownInWorker).mockImplementation(async (request) =>
				parseComposerMarkdown(request),
			);
			const rich = richEditor(editor);
			await pasteAndSettle(editor, '\n\n* one\n* two');
			const firstPaste = `${source}\n\n* one\n* two`;
			expect(textarea.value).toBe(firstPaste);
			rich.commands.setTextSelection(secondPaste ? 12 : 6);
			rich.commands.insertContent(' typed');
			await act(() => new Promise((resolve) => setTimeout(resolve, 0)));
			const typed = `${source} typed\n\n* one\n* two`;
			expect(textarea.value).toBe(typed);
			if (secondPaste) await pasteAndSettle(editor, ' more');
			const final = textarea.value;
			if (secondPaste) {
				expect(final).toBe(`${source} typed more\n\n* one\n* two`);
				expect(rich.commands.undo()).toBe(true);
				await waitFor(() => expectEquivalentMarkdown(textarea.value, typed));
			}
			expect(rich.commands.undo()).toBe(true);
			await waitFor(() => expectEquivalentMarkdown(textarea.value, firstPaste));
			expect(rich.commands.undo()).toBe(true);
			await waitFor(() => expectEquivalentMarkdown(textarea.value, source));
			expect(rich.commands.redo()).toBe(true);
			await waitFor(() => expectEquivalentMarkdown(textarea.value, firstPaste));
			expect(rich.commands.redo()).toBe(true);
			await waitFor(() => expectEquivalentMarkdown(textarea.value, typed));
			if (secondPaste) {
				expect(rich.commands.redo()).toBe(true);
				await waitFor(() => expectEquivalentMarkdown(textarea.value, final));
			}
		},
	);
	it.each([6, 12])(
		'retains pasted content after undoing a corrected typo at position %s',
		async (position) => {
			const source = 'Intro\n\nlast';
			const { editor, textarea } = await formatted({ source });
			vi.mocked(parseComposerMarkdownInWorker).mockImplementation(async (request) =>
				parseComposerMarkdown(request),
			);
			const rich = richEditor(editor);
			await pasteAndSettle(editor, '\n\n* one\n* two');
			const pasted = `${source}\n\n* one\n* two`;
			expect(textarea.value).toBe(pasted);
			rich.commands.setTextSelection(position);
			rich.commands.insertContent('x');
			rich.commands.deleteRange({ from: position, to: position + 1 });
			await act(() => new Promise((resolve) => setTimeout(resolve, 0)));
			expect(textarea.value).toBe(pasted);
			expect(rich.commands.undo()).toBe(true);
			await act(() => new Promise((resolve) => setTimeout(resolve, 0)));
			expectEquivalentMarkdown(textarea.value, pasted);
			expect(rich.commands.undo()).toBe(true);
			await waitFor(() => expect(textarea.value).toBe(source));
			expect(rich.commands.redo()).toBe(true);
			await waitFor(() => expectEquivalentMarkdown(textarea.value, pasted));
			expect(rich.commands.redo()).toBe(true);
			await act(() => new Promise((resolve) => setTimeout(resolve, 0)));
			expectEquivalentMarkdown(textarea.value, pasted);
		},
	);
	it.each(['restore', 'append', 'source', 'hidden', 'outside'])(
		'keeps raw clipboard text during a pending parse and a later %s', async (action) => {
			const { editor, textarea, rerender } = await formatted({ source: 'before' });
			const outside = document.createElement('button');
			document.body.append(outside);
			const pending = Promise.withResolvers<ReturnType<typeof parseComposerMarkdown>>();
			vi.mocked(parseComposerMarkdownInWorker).mockReturnValueOnce(pending.promise);
			const transfer = new DataTransfer();
			transfer.setData('text/plain', ' **pasted**');
			await fireEvent.paste(editor, { clipboardData: transfer });
			expect(screen.getByRole('textbox', { name: 'Formatted message' })).toBe(editor);
			expect(textarea.value).toBe('before **pasted**');
			expect(screen.getByRole('button', { name: 'Pasting text...' }).hasAttribute('disabled')).toBe(true);
			if (action === 'restore' || action === 'append') await fireEvent.click(screen.getByTestId(`${action}-draft`));
			else if (action === 'source') await selectMode('source');
			else if (action === 'hidden') await rerender({ isVisible: false });
			else {
				await fireEvent.pointerDown(outside);
				outside.focus();
			}
			await act(() => pending.resolve(parseComposerMarkdown({ source: 'before **pasted**', caret: 17 })));
			if (action === 'hidden') await rerender({ isVisible: true });
			await act(() => new Promise((resolve) => setTimeout(resolve, 0)));
			expect(textarea.value).toBe('before **pasted**' + (action === 'append' ? '\n\nAppended review block' : ''));
			if (action === 'restore' || action === 'outside') expect(screen.getByRole('textbox', { name: 'Formatted message' })).toBe(editor);
			else expect(screen.queryByRole('textbox', { name: 'Formatted message' })).toBeNull();
			if (action === 'outside') expect(document.activeElement).toBe(outside);
			outside.remove();
		},
	);
	it.each(['hidden', 'admission'])(
		'preserves an oversized literal paste completed while %s',
		async (blocker) => {
			const pending = Promise.withResolvers<string>();
			vi.mocked(serializeComposerMarkdownPasteInWorker).mockReturnValueOnce(pending.promise);
			const { editor, textarea, rerender } = await formatted({ selectedStatus: 'draft' });
			await pasteAndSettle(editor, 'x'.repeat(40_000));
			expect(serializeComposerMarkdownPasteInWorker).toHaveBeenCalledOnce();
			await rerender(blocker === 'hidden' ? { isVisible: false } : { directAdmissionPending: true });
			await act(() => pending.resolve('completed paste'));
			await rerender(blocker === 'hidden' ? { isVisible: true } : { directAdmissionPending: false });
			await waitFor(() => expect(textarea.value).toBe('completed paste'));
			expect(screen.queryByRole('textbox', { name: 'Formatted message' })).toBeNull();
		},
	);
	it('retains the Source caret when a multiline paste cannot map into the rich document', async () => {
		const { editor, textarea } = await formatted({ source: 'first\n\nsecond\n\nthird' });
		vi.mocked(parseComposerMarkdownInWorker).mockImplementation(async (request) => parseComposerMarkdown(request));
		richEditor(editor).commands.setTextSelection(6);
		const text = '\n\n- one\n- two\n\n';
		const transfer = new DataTransfer();
		transfer.setData('text/plain', text);
		await fireEvent.paste(editor, { clipboardData: transfer });
		await act(() => new Promise((resolve) => setTimeout(resolve, 0)));
		expect(screen.queryByRole('textbox', { name: 'Formatted message' })).toBeNull();
		expect(textarea.selectionStart).toBe('first'.length + text.length);
		expect(textarea.selectionEnd).toBe(textarea.selectionStart);
	});
	it.each(['[destination]: https://example.test/resource', 'Review this\n\n[destination]: https://example.test/resource'])(
		'keeps a restored reference definition in Source: %s', async (source) => {
			vi.mocked(parseComposerMarkdownInWorker).mockImplementation(async (request) => parseComposerMarkdown(request));
			render(PromptComposerTestHost, { selectedChatId: 'markdown-reference', selectedStatus: 'running' });
			const textarea = screen.getByRole<HTMLTextAreaElement>('textbox');
			await fireEvent.input(textarea, { target: { value: source } });
			await selectMode('formatted');
			await act(() => new Promise((resolve) => setTimeout(resolve, 0)));
			expect(screen.queryByRole('textbox', { name: 'Formatted message' })).toBeNull();
			expect(textarea.value).toBe(source);
			expect(screen.getByTestId<HTMLSelectElement>('composer-input-mode').value).toBe('formatted');
		},
	);
	it.each([
		{ source: 'Review @alice', executor: remoteExecutor },
		{ source: '/cl', executor: { ...remoteExecutor, availability: 'offline' as const } },
	])('retries pending formatting when the palette for $source is hidden', async ({ source, executor }) => {
		let complete!: (value: ReturnType<typeof parseComposerMarkdown>) => void;
		vi.mocked(parseComposerMarkdownInWorker)
			.mockReturnValueOnce(new Promise((resolve) => { complete = resolve; }))
			.mockImplementation(async (request) => parseComposerMarkdown(request));
		render(PromptComposerTestHost, {
			selectedChatId: 'hidden-palette',
			selectedStatus: 'draft',
			selectedExecutorId: executor.id,
			executors: [localExecutor, executor],
		});
		const textarea = screen.getByRole<HTMLTextAreaElement>('textbox');
		await fireEvent.input(textarea, { target: { value: 'Review' } });
		await selectMode('formatted');
		await fireEvent.input(textarea, { target: { value: source } });
		expect(screen.queryByRole('listbox')).toBeNull();
		expect(vi.mocked(parseComposerMarkdownInWorker).mock.calls.map(([request]) => request.source))
			.toEqual(['Review', source]);
		complete(parseComposerMarkdown({ source: 'Review' }));
		await screen.findByRole('textbox', { name: 'Formatted message' });
		expect(textarea.value).toBe(source);
	});
	it('does not cancel a newer restore when revealing a postponed append', async () => {
		const { textarea, rerender } = await formatted({ source: 'Review' });
		vi.mocked(parseComposerMarkdownInWorker).mockImplementation(async (request) => parseComposerMarkdown(request));
		await rerender({ isVisible: false });
		await fireEvent.click(screen.getByTestId('append-draft'));
		await fireEvent.click(screen.getByTestId('restore-draft'));
		await rerender({ isVisible: true });
		await screen.findByRole('textbox', { name: 'Formatted message' });
		expect(textarea.value).toBe('Review\n\nAppended review block');
		const lastCall = vi.mocked(parseComposerMarkdownInWorker).mock.calls.at(-1)!;
		expect(lastCall[0].source).toBe(textarea.value);
		expect(lastCall[1]?.aborted).toBe(false);
	});
	it.each(['/', 'Review ;;', 'Review @src'])(
		'keeps the source palette open after typing %j during conversion',
		async (source) => {
			const commands = vi.spyOn(commandsApi, 'getSlashCommands').mockResolvedValue([]);
			const files = vi.spyOn(filesApi, 'getFileList').mockResolvedValue([]);
			let complete!: (value: ReturnType<typeof parseComposerMarkdown>) => void;
			const pending = new Promise<ReturnType<typeof parseComposerMarkdown>>((resolve) => {
				complete = resolve;
			});
			vi.mocked(parseComposerMarkdownInWorker).mockReturnValue(pending);
			render(PromptComposerTestHost, { selectedChatId: 'pending-palette', selectedStatus: 'draft' });
			const textarea = screen.getByRole<HTMLTextAreaElement>('textbox');
			await fireEvent.input(textarea, { target: { value: 'Review' } });
			await selectMode('formatted');
			textarea.focus();
			await fireEvent.input(textarea, { target: { value: source } });
			const palette = await screen.findByRole('listbox');
			expect(parseComposerMarkdownInWorker).toHaveBeenCalledOnce();
			expect(vi.mocked(parseComposerMarkdownInWorker).mock.calls[0][1]?.aborted).toBe(true);
			complete(parseComposerMarkdown({ source: 'Review' }));
			await pending;
			await loadComposerMarkdownEditor();
			expect(screen.queryByRole('textbox', { name: 'Formatted message' })).toBeNull();
			expect(screen.getByRole('listbox')).toBe(palette);
			expect(textarea.value).toBe(source);
			expect(textarea.selectionStart).toBe(source.length);
			commands.mockRestore();
			files.mockRestore();
		},
	);
	it('cancels pending conversion before typing into an externally appended draft', async () => {
		let complete!: (value: ReturnType<typeof parseComposerMarkdown>) => void;
		const pending = new Promise<ReturnType<typeof parseComposerMarkdown>>((resolve) => {
			complete = resolve;
		});
		vi.mocked(parseComposerMarkdownInWorker).mockReturnValue(pending);
		render(PromptComposerTestHost, { selectedChatId: 'pending-append' });
		const textarea = screen.getByRole<HTMLTextAreaElement>('textbox');
		await fireEvent.input(textarea, { target: { value: 'Review' } });
		await selectMode('formatted');
		const append = screen.getByTestId('append-draft');
		append.focus();
		await fireEvent.click(append);
		expect(document.activeElement).toBe(append);
		expect(textarea.value).toBe('Review\n\nAppended review block');
		expect(vi.mocked(parseComposerMarkdownInWorker).mock.calls[0][1]?.aborted).toBe(true);
		textarea.focus();
		await fireEvent.input(textarea, { target: { value: textarea.value + '!' } });
		expect(parseComposerMarkdownInWorker).toHaveBeenCalledOnce();
		complete(parseComposerMarkdown({ source: 'Review' }));
		await pending;
		await loadComposerMarkdownEditor();
		expect(screen.queryByRole('textbox', { name: 'Formatted message' })).toBeNull();
		expect(textarea.value).toBe('Review\n\nAppended review block!');
		expect(document.activeElement).toBe(textarea);
	});
	it.each(['deleted text', 'hard break'])(
		'resets rich history and focus delivery in place after clearing an empty draft with %s',
		async (content) => {
			const { editor, textarea, rerender } = await formatted({ source: 'old draft' });
			const previous = richEditor(editor);
			previous.commands.clearContent(true);
			if (content === 'hard break') previous.commands.setHardBreak();
			await fireEvent.click(screen.getByRole('button', { name: 'Clear draft' }));
			const current = screen.getByRole('textbox', { name: 'Formatted message' });
			expect(current).toBe(editor);
			expect(previous.isDestroyed).toBe(false);
			expect(richEditor(current).commands.undo()).toBe(false);
			expect(richEditor(current).getJSON()).toEqual({
				type: 'doc',
				content: [{ type: 'paragraph' }],
			});
			expect(textarea.value).toBe('');
			expect(document.querySelector('textarea')).toBe(textarea);
			screen.getByRole('button', { name: 'Clear draft' }).focus();
			await rerender({ focusRequestToken: 1 });
			await waitFor(() => expect(document.activeElement).toBe(current));
		},
	);
	it.each(['button', 'request'])('cancels pending formatting through expanded-editor %s entry', async (entry) => {
		const { textarea, rerender } = await formatted();
		await selectMode('source');
		let complete!: (value: ReturnType<typeof parseComposerMarkdown>) => void;
		vi.mocked(parseComposerMarkdownInWorker).mockReturnValue(new Promise((resolve) => { complete = resolve; }));
		await selectMode('formatted');
		const calls = vi.mocked(parseComposerMarkdownInWorker).mock.calls;
		const callCount = calls.length;
		const signal = calls[callCount - 1][1];
		if (entry === 'button') await fireEvent.click(screen.getByRole('button', { name: 'Open expanded composer' }));
		else await rerender({ composerEditorOpenRequestId: 1 });
		await screen.findByRole('dialog');
		expect(signal?.aborted).toBe(true);
		complete(parseComposerMarkdown({ source: table }));
		await fireEvent.keyDown(screen.getByRole('dialog'), { key: 'Escape' });
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		expect(screen.queryByRole('textbox', { name: 'Formatted message' })).toBeNull();
		expect(textarea.value).toBe(table);
		expect(parseComposerMarkdownInWorker).toHaveBeenCalledTimes(callCount);
	});
	it.each([false, true])('restores an empty formatted draft after clearing (admission blocked=%s)', async (blocked) => {
		const { rerender, textarea } = await formatted({ selectedStatus: 'draft' });
		if (blocked) await rerender({ directAdmissionPending: true });
		await fireEvent.click(screen.getByRole('button', { name: 'Clear draft' }));
		expect(textarea.value).toBe('');
		if (blocked) await rerender({ directAdmissionPending: false });
		await waitFor(() => expect(screen.getByRole('textbox', { name: 'Formatted message' }).textContent).toBe(''));
	});
	it('hands prompt recall from an empty formatted draft to Source without losing navigation', async () => {
		const { editor, textarea, rerender } = await formatted({ source: '' });
		await rerender({
			recallPrompts: [
				{ ordinal: 2, content: 'newest prompt' },
				{ ordinal: 1, content: 'older prompt' },
			],
		});
		await fireEvent.keyDown(editor, { key: 'ArrowUp' });
		await waitFor(() => expect(document.activeElement).toBe(textarea));
		expect(textarea.value).toBe('newest prompt');
		await fireEvent.keyDown(textarea, { key: 'ArrowUp' });
		expect(textarea.value).toBe('older prompt');
		await fireEvent.keyDown(textarea, { key: 'ArrowDown' });
		expect(textarea.value).toBe('newest prompt');
		await fireEvent.keyDown(textarea, { key: 'ArrowDown' });
		expect(textarea.value).toBe('');
	});
	it.each(['', 'ordinary prose', '> quoted\r\n\r\n'])(
		'switches modes without rewriting %j',
		async (source) => {
			const { editor, textarea } = await formatted({ source });
			expect(editor.isConnected).toBe(true);
			expect(textarea.value).toBe(source);
			await selectMode('source');
			expect(screen.queryByRole('textbox', { name: 'Formatted message' })).toBeNull();
			expect(textarea.value).toBe(source);
		},
	);

	it('honors explicit shell focus requests without losing the Markdown draft', async () => {
		const { rerender, textarea, editor } = await formatted();
		await rerender({ selectedChatId: 'markdown-test', focusRequestToken: 1 });
		await waitFor(() => expect(document.activeElement).toBe(editor));
		expect(screen.getByRole('textbox', { name: 'Formatted message' })).toBe(editor);
		expect(textarea.value).toBe(table);
	});
	it('updates Markdown on a direct edit and submits that draft through the existing gate', async () => {
		const { editor, textarea, onsubmit } = await formatted();
		richEditor(editor).commands.setTextSelection(2);
		const transfer = new DataTransfer();
		transfer.setData('text/plain', 'edited ');
		await fireEvent.paste(editor, { clipboardData: transfer });
		await waitFor(() => expect(textarea.value).toContain('edited'));
		expect(textarea.value).toContain('`a  b`');
		await fireEvent.keyDown(editor, { key: 'Enter' });
		expect(onsubmit).not.toHaveBeenCalled();
		await fireEvent.click(screen.getByRole('button', { name: 'Send message' }));
		expect(onsubmit).toHaveBeenCalledOnce();
	});
	it('rewrites only the edited table and leaves the rest of the prompt as typed', async () => {
		const prompt =
			'<context>\nUse my_var in C:\\Users\\me, a < b && c\n</context>\n\n\n' +
			'| Setting | Value |\n| - | - |\n| max_tokens | <1ms |\n\n' +
			'[`run()`](https://example.test/docs)  \n';
		const { editor, textarea } = await formatted({ source: prompt });
		const rich = richEditor(editor);
		let position = 0;
		rich.state.doc.descendants((node, offset) => {
			if (node.type.name === 'text' && node.text === 'max_tokens')
				position = offset + node.nodeSize;
		});
		rich.commands.insertContentAt(position, '_limit');
		const edited = prompt.replace(
			'| - | - |\n| max_tokens |',
			'| --- | --- |\n| max_tokens_limit |',
		);
		await waitFor(() => expect(textarea.value).toBe(edited));
		rich.commands.undo();
		await waitFor(() => expect(textarea.value).toBe(prompt));
	});
	it('restores according to the explicit preference rather than Markdown detection', async () => {
		vi.mocked(parseComposerMarkdownInWorker).mockResolvedValue(
			parseComposerMarkdown({ source: table }),
		);
		render(PromptComposerTestHost, {
			selectedChatId: 'markdown-restore',
			selectedStatus: 'running',
		});
		const textarea = screen.getByRole<HTMLTextAreaElement>('textbox');
		await fireEvent.input(textarea, { target: { value: 'plain notes' } });
		await fireEvent.click(screen.getByTestId('restore-draft'));
		expect(parseComposerMarkdownInWorker).not.toHaveBeenCalled();
		await fireEvent.input(textarea, { target: { value: table } });
		await fireEvent.click(screen.getByTestId('restore-draft'));
		expect(parseComposerMarkdownInWorker).not.toHaveBeenCalled();
		await selectMode('formatted');
		await screen.findByRole('textbox', { name: 'Formatted message' });
		expect(textarea.value).toBe(table);
	});
	it('leaves pasted Markdown literal until Formatted is selected', async () => {
		const source = 'Ship **two** things:\n\n1. first\n2. second';
		vi.mocked(parseComposerMarkdownInWorker).mockImplementation(async (request) =>
			parseComposerMarkdown(request),
		);
		render(PromptComposerTestHost, { selectedChatId: 'markdown-paste', selectedStatus: 'running' });
		const textarea = screen.getByRole<HTMLTextAreaElement>('textbox');
		const transfer = new DataTransfer();
		transfer.setData('text/plain', source);
		await fireEvent.paste(textarea, { clipboardData: transfer });
		await fireEvent.input(textarea, { target: { value: source }, inputType: 'insertFromPaste' });
		expect(parseComposerMarkdownInWorker).not.toHaveBeenCalled();
		await selectMode('formatted');
		const editor = await screen.findByRole('textbox', { name: 'Formatted message' });
		expect(editor.querySelector('strong')?.textContent).toBe('two');
		expect(editor.querySelectorAll('ol > li')).toHaveLength(2);
		expect(textarea.value).toBe(source);
		expect(screen.queryByRole('group', { name: 'Message format' })).toBeNull();
	});
	it.each([
		['sh', false],
		['notes-markdown', true],
	])('formats literal input in mode %s only when it declares Markdown', async (model, formats) => {
		vi.mocked(parseComposerMarkdownInWorker).mockImplementation(async (request) =>
			parseComposerMarkdown(request),
		);
		const props = {
			selectedChatId: 'markdown-literal',
			executionPolicy: 'literal' as const,
			inputFormatByModel: { 'notes-markdown': 'markdown' as const },
		};
		const { rerender } = render(PromptComposerTestHost, { ...props, model });
		const textarea = screen.getByRole<HTMLTextAreaElement>('textbox');
		const source = "printf '%s\\n' _target_";
		await fireEvent.input(textarea, { target: { value: source } });
		if (formats) {
			await selectMode('formatted');
			const editor = await screen.findByRole('textbox', { name: 'Formatted message' });
			expect(editor.querySelector('em')?.textContent).toBe('target');
			await rerender({ ...props, model: 'sh' });
			await waitFor(() =>
				expect(screen.queryByRole('textbox', { name: 'Formatted message' })).toBeNull(),
			);
		} else {
			await new Promise((done) => setTimeout(done, 300));
			expect(parseComposerMarkdownInWorker).not.toHaveBeenCalled();
			expect(screen.queryByRole('textbox', { name: 'Formatted message' })).toBeNull();
		}
		expect(screen.queryByRole('button', { name: 'Formatted' })).toBeNull();
		expect(textarea.value).toBe(source);
	});
	it.each(['source', 'formatted'])('restores the %s preference when Markdown capability returns', async (mode) => {
		vi.mocked(parseComposerMarkdownInWorker).mockImplementation(async (request) =>
			parseComposerMarkdown(request),
		);
		const props = {
			selectedChatId: 'markdown-capability',
			executionPolicy: 'literal' as const,
			inputFormatByModel: { 'notes-markdown': 'markdown' as const },
		};
		const { rerender } = render(PromptComposerTestHost, { ...props, model: 'notes-markdown' });
		const textarea = screen.getByRole<HTMLTextAreaElement>('textbox');
		await fireEvent.click(screen.getByTestId('restore-draft'));
		await fireEvent.input(textarea, { target: { value: '**retained** draft' } });
		await selectMode('formatted');
		await screen.findByRole('textbox', { name: 'Formatted message' });
		if (mode === 'source') await selectMode('source');
		await rerender({ ...props, model: 'sh' });
		expect(screen.queryByRole('button', { name: 'Formatted' })).toBeNull();
		expect(screen.queryByRole('textbox', { name: 'Formatted message' })).toBeNull();
		await rerender({ ...props, model: 'notes-markdown' });
		if (mode === 'formatted') await screen.findByRole('textbox', { name: 'Formatted message' });
		else expect(screen.queryByRole('textbox', { name: 'Formatted message' })).toBeNull();
		expect(screen.getByTestId<HTMLSelectElement>('composer-input-mode').value).toBe(mode);
		expect(textarea.value).toBe('**retained** draft');
	});
	it.each([
		{ name: 'hidden', blocked: { isVisible: false }, ready: { isVisible: true } },
		{ name: 'unpresented', blocked: { isPresented: false }, ready: { isPresented: true } },
		{ name: 'admission', blocked: { directAdmissionPending: true }, ready: { directAdmissionPending: false } },
	])('keeps a later append in Source after capability returns during $name', async ({ blocked, ready }) => {
		vi.mocked(parseComposerMarkdownInWorker).mockImplementation(async (request) =>
			parseComposerMarkdown(request),
		);
		const props = {
			selectedChatId: 'blocked-capability',
			selectedStatus: 'draft' as const,
			executionPolicy: 'literal' as const,
			inputFormatByModel: { 'notes-markdown': 'markdown' as const },
		};
		const { rerender } = render(PromptComposerTestHost, { ...props, model: 'notes-markdown' });
		const textarea = screen.getByRole<HTMLTextAreaElement>('textbox');
		await fireEvent.click(screen.getByTestId('restore-draft'));
		await fireEvent.input(textarea, { target: { value: '**retained** draft' } });
		await selectMode('formatted');
		await screen.findByRole('textbox', { name: 'Formatted message' });
		await rerender({ ...props, ...blocked, model: 'sh' });
		await rerender({ ...props, ...blocked, model: 'notes-markdown' });
		expect(parseComposerMarkdownInWorker).toHaveBeenCalledOnce();
		await fireEvent.click(screen.getByTestId('append-draft'));
		await rerender({ ...props, ...ready, model: 'notes-markdown' });
		expect(parseComposerMarkdownInWorker).toHaveBeenCalledOnce();
		expect(screen.queryByRole('textbox', { name: 'Formatted message' })).toBeNull();
		expect(textarea.value).toBe('**retained** draft\n\nAppended review block');
	});
	it('opens the snippet palette for a trigger typed after formatted content', async () => {
		const source = '**context** then';
		const { editor, textarea } = await formatted({ source, snippetTemplate: 'appended' });
		richEditor(editor).chain().focus('end').insertContent(' ;;').run();
		await waitFor(() =>
			expect(screen.queryByRole('textbox', { name: 'Formatted message' })).toBeNull(),
		);
		expect(textarea.value).toBe(source + ' ;;');
		expect(textarea.selectionStart).toBe(source.length + 3);
		await fireEvent.click(await screen.findByRole('option', { name: /\breview\b/i }));
		await waitFor(() => expect(textarea.value).toBe(source + ' appended'));
		expect(snippetsApi.expandPreamble).not.toHaveBeenCalled();
	});
	it('keeps Formatted mode when a draft is emptied', async () => {
		const { editor, textarea } = await formatted();
		richEditor(editor).commands.clearContent(true);
		await waitFor(() => expect(textarea.value).toBe(''));
		expect(screen.getByRole('textbox', { name: 'Formatted message' })).toBe(editor);
	});
	it('hands a draft with no formatting left to the plain editor with its commands', async () => {
		const commands = vi.spyOn(commandsApi, 'getSlashCommands').mockResolvedValue([]);
		const { editor, textarea } = await formatted({ selectedStatus: 'draft' });
		const rich = richEditor(editor);
		rich.chain().selectAll().insertContent('/in').run();
		await waitFor(() =>
			expect(screen.queryByRole('textbox', { name: 'Formatted message' })).toBeNull(),
		);
		expect(textarea.value).toBe('/in');
		await waitFor(() => expect(document.activeElement).toBe(textarea));
		expect(textarea.selectionStart).toBe(3);
		await waitFor(() => expect(commands).toHaveBeenCalled());
		commands.mockRestore();
	});
	it('keeps an empty undo history inside Formatted mode', async () => {
		const { editor, textarea } = await formatted();
		await fireEvent.keyDown(editor, { key: 'z', ctrlKey: true });
		expect(screen.getByRole('textbox', { name: 'Formatted message' })).toBe(editor);
		expect(textarea.value).toBe(table);
	});
	it('keeps undo inside the formatted view once the draft was edited', async () => {
		const { editor, textarea } = await formatted();
		const rich = richEditor(editor);
		rich.commands.insertContentAt(2, 'x');
		await waitFor(() => expect(textarea.value).not.toBe(table));
		rich.commands.undo();
		await fireEvent.keyDown(editor, { key: 'z', ctrlKey: true });
		expect(screen.getByRole('textbox', { name: 'Formatted message' })).toBe(editor);
		expect(textarea.value).toBe(table);
	});
	it('returns to source when another surface changes a formatted draft', async () => {
		const { textarea } = await formatted();
		await fireEvent.click(screen.getByTestId('append-draft'));
		await waitFor(() =>
			expect(screen.queryByRole('textbox', { name: 'Formatted message' })).toBeNull(),
		);
		expect(textarea.value).toBe(table + '\n\nAppended review block');
		expect(screen.queryByRole('button', { name: 'Format Markdown' })).toBeNull();
	});
	it('never submits a replayed Enter, with or without a preceding Shift key', async () => {
		const { editor, onsubmit } = await formatted();
		const rich = richEditor(editor);
		editor.dispatchEvent(
			new KeyboardEvent('keydown', { key: 'Shift', shiftKey: true, bubbles: true }),
		);
		const replayed = new KeyboardEvent('keydown', { key: 'Enter', cancelable: true });
		rich.view.someProp('handleKeyDown', (handler) => handler(rich.view, replayed));
		expect(onsubmit).not.toHaveBeenCalled();
		editor.dispatchEvent(new KeyboardEvent('keyup', { key: 'Shift', bubbles: true }));
		rich.view.someProp('handleKeyDown', (handler) => handler(rich.view, replayed));
		expect(onsubmit).not.toHaveBeenCalled();
	});

	describe('formatted composer Apple hardware keyboard shortcuts', () => {
		function trustedEnter(target: HTMLElement, init: KeyboardEventInit = {}) {
			const event = new KeyboardEvent('keydown', {
				key: 'Enter',
				keyCode: 13,
				bubbles: true,
				cancelable: true,
				...init,
			});
			Object.defineProperty(event, 'isTrusted', { value: true });
			target.dispatchEvent(event);
			return event;
		}

		it('submits Shift+Enter on mobile layout hardware keyboard while keeping Enter newline', async () => {
			const { editor, onsubmit } = await formatted({
				source: 'Draft text',
				testHostProps: { isMobile: true, mobileSendKey: 'shift-enter' },
			});
			const rich = richEditor(editor);

			trustedEnter(editor, { shiftKey: false });
			expect(onsubmit).not.toHaveBeenCalled();
			expect(rich.state.doc.firstChild?.lastChild?.type.name).toBe('hardBreak');

			trustedEnter(editor, { shiftKey: true });
			expect(onsubmit).toHaveBeenCalledOnce();
		});

		it('keeps Shift+Enter and Enter as newlines in mobile layout by default (mobileSendKey none)', async () => {
			const { editor, textarea, onsubmit } = await formatted({
				source: 'Ship **two**',
				testHostProps: { isMobile: true, sendByShiftEnter: false },
			});
			const rich = richEditor(editor);

			trustedEnter(editor, { shiftKey: true });
			expect(onsubmit).not.toHaveBeenCalled();
			await act(() => {
				rich.commands.insertContent('between');
			});
			trustedEnter(editor, { shiftKey: false });

			expect(onsubmit).not.toHaveBeenCalled();
			expect(rich.state.doc.textContent).toContain('between');
			expect(textarea.value).toContain('between');
			expect(textarea.value).not.toBe('Ship **two**');
			expect(textarea.value).toMatch(/Ship \*\*two\*\*[\s\S]*between/);
		});

		it('steers Cmd+Enter on mobile layout formatted composer without inserting a newline', async () => {
			const onSteerPreferredSubmit = vi.fn();
			const { editor, onsubmit } = await formatted({
				source: 'Draft text',
				testHostProps: { isMobile: true, steerWithCtrlEnter: true, onSteerPreferredSubmit },
			});
			const rich = richEditor(editor);

			const steerEvent = trustedEnter(editor, { metaKey: true });

			expect(steerEvent.defaultPrevented).toBe(true);
			expect(onSteerPreferredSubmit).toHaveBeenCalledOnce();
			expect(onsubmit).not.toHaveBeenCalled();
			expect(rich.state.doc.textContent).toBe('Draft text');
		});

		it('submits Cmd+Enter in formatted composer when steering is disabled', async () => {
			const onSteerPreferredSubmit = vi.fn();
			const { editor, onsubmit } = await formatted({
				source: 'Draft text',
				testHostProps: { isMobile: true, steerWithCtrlEnter: false, onSteerPreferredSubmit },
			});

			const submitEvent = trustedEnter(editor, { metaKey: true });

			expect(submitEvent.defaultPrevented).toBe(true);
			expect(onsubmit).toHaveBeenCalledOnce();
			expect(onSteerPreferredSubmit).not.toHaveBeenCalled();
		});
	});
	it('opens the expanded source editor with the exact original draft', async () => {
		const { textarea } = await formatted();
		await fireEvent.click(screen.getByRole('button', { name: 'Open expanded composer' }));
		await screen.findByRole('dialog');
		expect(screen.queryByRole('textbox', { name: 'Formatted message' })).toBeNull();
		expect(textarea.value).toBe(table);
	});
	it('opens pasted content at the end and restores source before snippet insertion', async () => {
		const source = 'Prefix\n\n' + table;
		const { editor, textarea } = await formatted({ source });
		const rich = richEditor(editor);
		expect(rich.state.selection.$head.parent.textContent).toBe('a  b');
		expect(rich.state.selection.$head.parentOffset).toBe(4);
		rich.commands.setTextSelection(2);
		await openInsertWindow('Add to message');
		expect(screen.queryByRole('textbox', { name: 'Formatted message' })).toBeNull();
		expect(textarea.selectionStart).toBe(source.length);
		await fireEvent.click(await screen.findByRole('option', { name: /\breview\b/i }));
		await waitFor(() => expect(textarea.value).toBe(source + ' appended'));
		expect(snippetsApi.expandPreamble).not.toHaveBeenCalled();
	});
	it.each(['Ready', 'a  b'])(
		'escapes oversized text in table cell %s before falling back to source',
		async (original) => {
			const { editor, textarea } = await formatted();
			const rich = richEditor(editor);
			let position = 0;
			rich.state.doc.descendants((node, offset) => {
				if (node.type.name === 'text' && node.text === original) position = offset + node.nodeSize;
			});
			rich.commands.setTextSelection(position);
			const text = ' | literal `tick`\n'.repeat(2_000);
			const transfer = new DataTransfer();
			transfer.setData('text/plain', text);
			await fireEvent.paste(editor, { clipboardData: transfer });
			await waitFor(() =>
				expect(screen.queryByRole('textbox', { name: 'Formatted message' })).toBeNull(),
			);
			const manager = new MarkdownManager({
				extensions: composerMarkdownEditorExtensions(),
				markedOptions: { breaks: true },
			});
			configureComposerMarkdown(manager);
			const document = manager.parse(textarea.value);
			const rows = document.content![0].content!;
			expect(rows).toHaveLength(2);
			expect(rows.map((row) => row.content!.length)).toEqual([2, 2]);
			expect(
				rows[1]
					.content![original === 'Ready' ? 0 : 1].content![0].content!.map((node) =>
						node.type === 'hardBreak' ? '\n' : node.text,
					)
					.join(''),
			).toBe(original + text);
		},
	);
	it('keeps an oversized paste where secure-context random identifiers are unavailable', async () => {
		const { editor, textarea } = await formatted();
		richEditor(editor).commands.setTextSelection(2);
		const randomUUID = vi.spyOn(crypto, 'randomUUID').mockImplementation(() => {
			throw new TypeError('crypto.randomUUID is not a function');
		});
		const transfer = new DataTransfer();
		transfer.setData('text/plain', 'synthetic log\n'.repeat(3_000));
		await fireEvent.paste(editor, { clipboardData: transfer });
		await waitFor(() => expect(textarea.value).toContain('synthetic log'));
		expect(randomUUID).not.toHaveBeenCalled();
		randomUUID.mockRestore();
	});
	it('moves an oversized paste into source when its serialization fails', async () => {
		vi.mocked(serializeComposerMarkdownPasteInWorker).mockResolvedValueOnce(null);
		const { editor, textarea } = await formatted();
		const text = 'synthetic log\n'.repeat(3_000);
		const transfer = new DataTransfer();
		transfer.setData('text/plain', text);
		await fireEvent.paste(editor, { clipboardData: transfer });
		await waitFor(() => expect(textarea.value).toBe(table + '\n\n' + text));
		expect(screen.queryByRole('textbox', { name: 'Formatted message' })).toBeNull();
		expect(screen.getByTestId('notification').textContent).toContain(
			'cannot use formatted editing',
		);
	});
	it.each(['paste', 'drop'])(
		'keeps oversized %s text in source before HTML parsing',
		async (type) => {
			const { editor, textarea } = await formatted();
			richEditor(editor).commands.setTextSelection(2);
			const text = '$& synthetic log\n'.repeat(3_000);
			const transfer = new DataTransfer();
			transfer.setData('text/plain', text);
			transfer.setData('text/html', '<p>large</p>'.repeat(100_000));
			const reads = vi.spyOn(transfer, 'getData');
			if (type === 'paste') await fireEvent.paste(editor, { clipboardData: transfer });
			else await fireEvent.drop(editor, { dataTransfer: transfer, clientX: 0, clientY: 0 });
			await waitFor(() => expect(textarea.value).toContain('synthetic log'));
			expect(textarea.value).toContain('$& synthetic log');
			expect(reads).not.toHaveBeenCalledWith('text/html');
			expect(screen.queryByRole('textbox', { name: 'Formatted message' })).toBeNull();
			await waitFor(() => expect(document.activeElement).toBe(textarea));
		},
	);
	it('blocks readonly rich edits and keyboard submission during admission', async () => {
		const { editor, textarea, rerender, onsubmit } = await formatted({ selectedStatus: 'draft' });
		await rerender({
			selectedChatId: 'markdown-test',
			selectedStatus: 'draft',
			directAdmissionPending: true,
			onsubmit,
		});
		await waitFor(() => expect(editor.getAttribute('contenteditable')).toBe('false'));
		const transfer = new DataTransfer();
		transfer.setData('text/plain', 'blocked');
		await fireEvent.paste(editor, { clipboardData: transfer });
		await fireEvent.keyDown(editor, { key: 'Enter', ctrlKey: true });
		expect(textarea.value).toBe(table);
		expect(onsubmit).not.toHaveBeenCalled();
	});
	it('waits for oversized paste before allowing keyboard or button submission', async () => {
		let resolve!: (source: string) => void;
		vi.mocked(serializeComposerMarkdownPasteInWorker).mockReturnValueOnce(
			new Promise((done) => {
				resolve = done;
			}),
		);
		const { editor, textarea, onsubmit } = await formatted();
		const transfer = new DataTransfer();
		transfer.setData('text/plain', 'large clipboard '.repeat(3_000));
		await fireEvent.paste(editor, { clipboardData: transfer });
		await fireEvent.keyDown(editor, { key: 'Enter' });
		await fireEvent.keyDown(editor, { key: 'Enter', ctrlKey: true });
		const send = screen.getByRole('button', { name: 'Pasting text...' });
		expect(send.hasAttribute('disabled')).toBe(true);
		expect(screen.getByText('Pasting text...').getAttribute('aria-live')).toBe('polite');
		await fireEvent.click(send);
		expect(onsubmit).not.toHaveBeenCalled();
		resolve('completed paste');
		await waitFor(() => expect(textarea.value).toBe('completed paste'));
		await fireEvent.keyDown(textarea, { key: 'Enter' });
		expect(onsubmit).toHaveBeenCalledOnce();
	});
	it('keeps an oversized literal paste through a same-text restore request', async () => {
		const pendingPaste = Promise.withResolvers<string>();
		vi.mocked(serializeComposerMarkdownPasteInWorker).mockReturnValueOnce(pendingPaste.promise);
		const source = table;
		const { editor, textarea } = await formatted({ source });
		const text = 'large clipboard '.repeat(3_000);
		const transfer = new DataTransfer();
		transfer.setData('text/plain', text);
		await fireEvent.paste(editor, { clipboardData: transfer });
		const signal = vi.mocked(serializeComposerMarkdownPasteInWorker).mock.calls.at(-1)![1];
		await fireEvent.click(screen.getByTestId('restore-draft'));
		expect(signal?.aborted).toBe(false);
		const pasted = source + '\n\n' + text;
		pendingPaste.resolve(pasted);
		await waitFor(() => expect(textarea.value).toBe(pasted));
		expect(screen.queryByRole('textbox', { name: 'Formatted message' })).toBeNull();
	});
	it.each([false, true])('keeps an append after a pending paste restore in Source (hidden=%s)', async (hidden) => {
		const pendingPaste = Promise.withResolvers<string>();
		vi.mocked(serializeComposerMarkdownPasteInWorker).mockReturnValueOnce(pendingPaste.promise);
		const { editor, textarea, rerender } = await formatted();
		vi.mocked(parseComposerMarkdownInWorker).mockImplementation(async (request) => parseComposerMarkdown(request));
		const transfer = new DataTransfer();
		transfer.setData('text/plain', 'large clipboard '.repeat(3_000));
		await fireEvent.paste(editor, { clipboardData: transfer });
		const signal = vi.mocked(serializeComposerMarkdownPasteInWorker).mock.calls.at(-1)![1];
		await fireEvent.click(screen.getByTestId('restore-draft'));
		if (hidden) await rerender({ isVisible: false });
		await fireEvent.click(screen.getByTestId('append-draft'));
		expect(signal?.aborted).toBe(true);
		await act(() => pendingPaste.resolve('stale paste'));
		if (hidden) await rerender({ isVisible: true });
		await act(() => new Promise((resolve) => setTimeout(resolve, 0)));
		expect(textarea.value).toBe(table + '\n\nAppended review block');
		expect(parseComposerMarkdownInWorker).toHaveBeenCalledOnce();
		expect(screen.queryByRole('textbox', { name: 'Formatted message' })).toBeNull();
	});
	it('keeps a short selection-replacement paste in Source after a same-text restore', async () => {
		const pendingPaste = Promise.withResolvers<string | null>();
		vi.mocked(serializeComposerMarkdownPasteInWorker).mockReturnValueOnce(pendingPaste.promise);
		const content = 'x'.repeat(32_752);
		const source = '```\n' + content + '\n```';
		const replacement = 'short replacement';
		const { editor, textarea } = await formatted({ source });
		vi.mocked(parseComposerMarkdownInWorker).mockImplementation(async (request) => parseComposerMarkdown(request));
		richEditor(editor).commands.setTextSelection({ from: 1, to: content.length + 1 });
		const transfer = new DataTransfer();
		transfer.setData('text/plain', replacement);
		await fireEvent.paste(editor, { clipboardData: transfer });
		const [request, signal] = vi.mocked(serializeComposerMarkdownPasteInWorker).mock.calls.at(-1)!;
		await fireEvent.click(screen.getByTestId('restore-draft'));
		expect(signal?.aborted).toBe(false);
		const pasted = serializeComposerMarkdownPaste(request);
		expect(pasted).toBe('```\n' + replacement + '\n```');
		await act(() => pendingPaste.resolve(pasted));
		await act(() => new Promise((resolve) => setTimeout(resolve, 0)));
		expect(textarea.value).toBe(pasted);
		expect(parseComposerMarkdownInWorker).toHaveBeenCalledOnce();
		expect(screen.queryByRole('textbox', { name: 'Formatted message' })).toBeNull();
	});
	it('discards a stale pending paste when clearing a nonempty draft', async () => {
		const pendingPaste = Promise.withResolvers<string>();
		vi.mocked(serializeComposerMarkdownPasteInWorker).mockReturnValueOnce(pendingPaste.promise);
		const { editor, textarea } = await formatted();
		const transfer = new DataTransfer();
		transfer.setData('text/plain', 'large clipboard '.repeat(3_000));
		await fireEvent.paste(editor, { clipboardData: transfer });
		const signal = vi.mocked(serializeComposerMarkdownPasteInWorker).mock.calls.at(-1)![1];
		await fireEvent.click(screen.getByTestId('clear-draft'));
		expect(signal?.aborted).toBe(true);
		await act(() => pendingPaste.resolve('stale paste'));
		const emptyEditor = await screen.findByRole('textbox', { name: 'Formatted message' });
		expect(emptyEditor).not.toBe(editor);
		expect(emptyEditor.textContent).toBe('');
		expect(textarea.value).toBe('');
	});
	it('preserves a pending paste when the saved preference changes to Source', async () => {
		const pendingPaste = Promise.withResolvers<string>();
		vi.mocked(serializeComposerMarkdownPasteInWorker).mockReturnValueOnce(pendingPaste.promise);
		const { editor, textarea } = await formatted();
		const transfer = new DataTransfer();
		transfer.setData('text/plain', 'large clipboard '.repeat(3_000));
		await fireEvent.paste(editor, { clipboardData: transfer });
		const signal = vi.mocked(serializeComposerMarkdownPasteInWorker).mock.calls.at(-1)![1];
		await selectMode('source');
		expect(signal?.aborted).toBe(false);
		await act(() => pendingPaste.resolve('completed paste'));
		await act(() => new Promise((resolve) => setTimeout(resolve, 0)));
		expect(textarea.value).toBe('completed paste');
		expect(screen.queryByRole('textbox', { name: 'Formatted message' })).toBeNull();
		expect(parseComposerMarkdownInWorker).toHaveBeenCalledOnce();
	});
	it.each(['hidden', 'admission'])('keeps a later Source handoff after a preference change during %s', async (blocker) => {
		const { rerender, textarea } = await formatted({ selectedStatus: 'draft' });
		await selectMode('source');
		await rerender(blocker === 'hidden' ? { isVisible: false } : { directAdmissionPending: true });
		await selectMode('formatted');
		await fireEvent.click(screen.getByTestId('append-draft'));
		await rerender(blocker === 'hidden' ? { isVisible: true } : { directAdmissionPending: false });
		await act(() => new Promise((resolve) => setTimeout(resolve, 0)));
		expect(textarea.value).toBe(table + '\n\nAppended review block');
		expect(screen.queryByRole('textbox', { name: 'Formatted message' })).toBeNull();
		expect(parseComposerMarkdownInWorker).toHaveBeenCalledOnce();
	});
	it.each(['paste', 'drop'])(
		'routes image %s to attachments while retaining the rich draft',
		async (type) => {
			const { editor, textarea } = await formatted();
			const transfer = new DataTransfer();
			transfer.items.add(new File(['synthetic'], 'image.png', { type: 'image/png' }));
			if (type === 'paste') await fireEvent.paste(editor, { clipboardData: transfer });
			else await fireEvent.drop(editor, { dataTransfer: transfer });
			await waitFor(() =>
				expect(screen.getByTestId('composer-attachment-count').textContent).toBe('1'),
			);
			expect(textarea.value).toBe(table);
			expect(screen.getByRole('textbox', { name: 'Formatted message' })).toBe(editor);
		},
	);
	it('renders image references as text and prevents link navigation', async () => {
		const { editor } = await formatted({
			source:
				table +
				'\n\n![Synthetic alt](https://example.test/image.png)\n\n[Link](https://example.test)',
		});
		expect(editor.querySelector('img[src]')).toBeNull();
		expect(editor.textContent).toContain('Synthetic alt');
		const link = editor.querySelector('a')!;
		const event = new MouseEvent('click', { bubbles: true, cancelable: true });
		link.dispatchEvent(event);
		expect(event.defaultPrevented).toBe(true);
	});
});

function insertViaHandleTextInput(view: Editor['view'], text: string): void {
	const { from, to } = view.state.selection;
	const handled = view.someProp('handleTextInput', (handler) =>
		handler(view, from, to, text, () => view.state.tr.insertText(text, from, to)),
	);
	if (!handled) view.dispatch(view.state.tr.insertText(text, from, to));
}

function domSetParagraphText(view: Editor['view'], text: string): void {
	const paragraph = view.dom.querySelector('p')!;
	let node = Array.from(paragraph.childNodes).find(
		(child): child is Text => child.nodeType === Node.TEXT_NODE,
	);
	if (node) node.data = text;
	else {
		node = document.createTextNode(text);
		paragraph.replaceChildren(node);
	}
	document.getSelection()?.collapse(node, text.length);
}

const nextFrame = () => new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
const settle = (ms = 40) => act(() => new Promise((resolve) => setTimeout(resolve, ms)));

function dispatchComposition(
	target: HTMLElement,
	type: string,
	data?: string,
	cancelable = false,
): void {
	const event = new CompositionEvent(type, { bubbles: true, cancelable });
	if (data !== undefined) Object.defineProperty(event, 'data', { value: data });
	target.dispatchEvent(event);
}

function stubCoarsePointer(): () => void {
	const originalMatchMedia = window.matchMedia;
	window.matchMedia = ((query: string) =>
		query === '(pointer: coarse)'
			? {
					matches: true,
					media: query,
					onchange: null,
					addListener() {},
					removeListener() {},
					addEventListener() {},
					removeEventListener() {},
					dispatchEvent: () => false,
				}
			: originalMatchMedia.call(window, query)) as typeof window.matchMedia;
	return () => {
		window.matchMedia = originalMatchMedia;
	};
}

function monitorComposerFocus(expected: HTMLElement) {
	const blurEvents: string[] = [];
	const samples: Element[] = [];
	const recordSample = () => {
		if (document.activeElement) samples.push(document.activeElement);
		if (!expected.isConnected) blurEvents.push('editor disconnected from DOM');
	};
	const onFocusLoss = (event: Event) => {
		blurEvents.push(`${event.type}: ${(event.target as Element | null)?.tagName ?? 'unknown'}`);
	};
	const observer = new MutationObserver(() => {
		recordSample();
	});
	observer.observe(document.body, {
		subtree: true,
		childList: true,
		attributes: true,
		characterData: true,
	});
	window.addEventListener('focusout', onFocusLoss, true);
	window.addEventListener('blur', onFocusLoss, true);
	return {
		recordSample,
		blurEvents,
		samples,
		stop() {
			observer.disconnect();
			window.removeEventListener('focusout', onFocusLoss, true);
			window.removeEventListener('blur', onFocusLoss, true);
		},
	};
}

async function mountSwitchBase(
	drafts: Record<string, string>,
	initialSource = 'Alpha',
	chatId = 'chat-a',
) {
	vi.mocked(parseComposerMarkdownInWorker).mockImplementation(async (request) =>
		parseComposerMarkdown(request),
	);
	const onsubmit = vi.fn();
	const onSteerPreferredSubmit = vi.fn();
	const rendered = render(PromptComposerTestHost, {
		selectedChatId: chatId,
		selectedStatus: 'running',
		initialDrafts: drafts,
		onsubmit,
		onSteerPreferredSubmit,
	});
	const textarea = document.querySelector<HTMLTextAreaElement>('[data-composer-plain-input]')!;
	await fireEvent.input(textarea, { target: { value: initialSource } });
	await selectMode('formatted');
	const editor = await screen.findByRole('textbox', { name: 'Formatted message' });
	await waitFor(() => expect(document.activeElement).toBe(editor));
	return { ...rendered, editor, textarea, onsubmit, onSteerPreferredSubmit };
}

async function mountFormattedChat(
	source: string,
	chatId = 'chat-a',
	initialDrafts: Record<string, string> = {},
) {
	return mountSwitchBase({ [chatId]: source, ...initialDrafts }, source, chatId);
}

async function mountAWithB(bDraft: string, holdSource?: string) {
	const base = await mountSwitchBase({ 'chat-a': 'Alpha', 'chat-b': bDraft });
	const pending = Promise.withResolvers<ReturnType<typeof parseComposerMarkdown>>();
	if (holdSource !== undefined) {
		vi.mocked(parseComposerMarkdownInWorker).mockImplementation((request) =>
			request.source === holdSource
				? pending.promise
				: Promise.resolve(parseComposerMarkdown(request)),
		);
	}
	return { ...base, plain: base.textarea, pending };
}

async function pendingSwitchB(draft = 'Beta base') {
	const mounted = await mountAWithB(draft, draft);
	mounted.editor.focus();
	await mounted.rerender({ selectedChatId: 'chat-b' });
	await settle();
	return mounted;
}

describe('persistent formatted chat switches', () => {
	it('keeps the exact same .ProseMirror focused across chat A -> empty chat B with no unfocused interval', async () => {
		const { editor, rerender } = await mountFormattedChat('Alpha **one**', 'chat-a', {
			'chat-b': '',
		});
		const monitor = monitorComposerFocus(editor);
		try {
			const rerenderPromise = rerender({ selectedChatId: 'chat-b', selectedStatus: 'running' });
			monitor.recordSample();
			await rerenderPromise;
			monitor.recordSample();
			await tick();
			monitor.recordSample();
			for (let frame = 0; frame < 3; frame += 1) {
				await Promise.resolve();
				monitor.recordSample();
				await nextFrame();
				monitor.recordSample();
			}

			expect(monitor.blurEvents).toEqual([]);
			expect(monitor.samples.length).toBeGreaterThan(5);
			expect(monitor.samples.every((node) => node === editor)).toBe(true);
			expect(document.activeElement).toBe(editor);
			expect(richEditor(editor).state.doc.textContent).toBe('');
			expect(screen.getByRole('textbox', { name: 'Formatted message' })).toBe(editor);
		} finally {
			monitor.stop();
		}
	});

	it('keeps the exact same .ProseMirror focused while non-empty chat B draft parses asynchronously', async () => {
		const { editor, textarea, rerender } = await mountFormattedChat('Alpha **one**', 'chat-a', {
			'chat-b': 'Beta **two**',
		});
		const workerB = Promise.withResolvers<ReturnType<typeof parseComposerMarkdown>>();
		vi.mocked(parseComposerMarkdownInWorker).mockImplementation((request) =>
			request.source.startsWith('Beta')
				? workerB.promise
				: Promise.resolve(parseComposerMarkdown(request)),
		);

		const monitor = monitorComposerFocus(editor);
		try {
			const rerenderPromise = rerender({ selectedChatId: 'chat-b', selectedStatus: 'running' });
			monitor.recordSample();
			await rerenderPromise;
			monitor.recordSample();

			for (let frame = 0; frame < 3; frame += 1) {
				await Promise.resolve();
				monitor.recordSample();
				await nextFrame();
				monitor.recordSample();
				expect(document.activeElement).toBe(editor);
				expect(editor.isConnected).toBe(true);
			}

			workerB.resolve(parseComposerMarkdown({ source: 'Beta **two**' }));
			await workerB.promise;
			await act(() => tick());
			await nextFrame();
			monitor.recordSample();

			expect(monitor.blurEvents).toEqual([]);
			expect(monitor.samples.length).toBeGreaterThan(5);
			expect(monitor.samples.every((node) => node === editor)).toBe(true);
			expect(document.activeElement).toBe(editor);
			expect(editor.textContent).toContain('Beta two');
			expect(textarea.value).toBe('Beta **two**');
			expect(textarea.closest('[hidden]')).not.toBeNull();
		} finally {
			monitor.stop();
		}
	});

	it('never focuses the hidden textarea during a shell focus request on a formatted chat switch', async () => {
		const { editor, textarea, rerender } = await mountFormattedChat('Alpha one', 'chat-a', {
			'chat-b': 'Beta two',
		});
		editor.focus({ preventScroll: true });
		expect(document.activeElement).toBe(editor);

		await rerender({ selectedChatId: 'chat-b', selectedStatus: 'running' });
		await rerender({ selectedChatId: 'chat-b', focusRequestToken: 1, selectedStatus: 'running' });

		await waitFor(() => expect(richEditor(editor).state.doc.textContent).toBe('Beta two'));
		expect(document.activeElement).toBe(editor);
		expect(textarea.closest('[hidden]')).not.toBeNull();
	});

	it('does not cancel mouse mousedown or steal focus mid-hold on a draggable row, restores on mouseup/click across switch, and disarms on dragstart', async () => {
		const restoreCoarsePointer = stubCoarsePointer();
		let row: HTMLDivElement | null = null;
		try {
			const { editor, rerender } = await mountFormattedChat('Alpha one', 'chat-a', {
				'chat-b': 'Beta two',
			});
			const originalProseMirror = editor;
			row = document.createElement('div');
			row.setAttribute('draggable', 'true');
			row.tabIndex = 0;
			const button = document.createElement('button');
			button.type = 'button';
			row.appendChild(button);
			document.body.appendChild(row);

			const makeMousePointerDown = () => {
				const event = new PointerEvent('pointerdown', {
					pointerType: 'mouse',
					button: 0,
					bubbles: true,
				});
				Object.defineProperty(event, 'pointerType', { value: 'mouse' });
				Object.defineProperty(event, 'pointerId', { value: 11 });
				Object.defineProperty(event, 'button', { value: 0 });
				return event;
			};
			button.dispatchEvent(makeMousePointerDown());

			button.addEventListener('mousedown', (event) => preserveComposerFocusOnMouseDown(event));
			let pendingSwitch: Promise<unknown> = Promise.resolve();
			button.addEventListener('click', () => {
				pendingSwitch = rerender({ selectedChatId: 'chat-b', selectedStatus: 'running' });
				restorePendingComposerFocusOnClick();
			});

			const down = new MouseEvent('mousedown', {
				bubbles: true,
				cancelable: true,
				button: 0,
			});
			button.dispatchEvent(down);
			expect(down.defaultPrevented).toBe(false);

			button.focus();
			expect(document.activeElement).toBe(button);

			button.dispatchEvent(
				new MouseEvent('mouseup', { bubbles: true, cancelable: true, button: 0 }),
			);
			expect(document.activeElement).toBe(editor);

			button.click();
			await pendingSwitch;
			expect(screen.getByRole('textbox', { name: 'Formatted message' })).toBe(originalProseMirror);
			expect(document.activeElement).toBe(originalProseMirror);

			for (let frame = 0; frame < 3; frame += 1) {
				await Promise.resolve();
				expect(document.activeElement).toBe(originalProseMirror);
				await nextFrame();
				expect(screen.getByRole('textbox', { name: 'Formatted message' })).toBe(
					originalProseMirror,
				);
				expect(document.activeElement).toBe(originalProseMirror);
			}

			await waitFor(() =>
				expect(richEditor(originalProseMirror).state.doc.textContent).toBe('Beta two'),
			);
			expect(screen.getByRole('textbox', { name: 'Formatted message' })).toBe(originalProseMirror);
			expect(document.activeElement).toBe(originalProseMirror);

			button.dispatchEvent(makeMousePointerDown());
			button.dispatchEvent(
				new MouseEvent('mousedown', { bubbles: true, cancelable: true, button: 0 }),
			);
			button.focus();
			expect(document.activeElement).toBe(button);
			row.dispatchEvent(new DragEvent('dragstart', { bubbles: true, cancelable: true }));
			button.dispatchEvent(
				new MouseEvent('mouseup', { bubbles: true, cancelable: true, button: 0 }),
			);
			restorePendingComposerFocusOnClick();
			expect(document.activeElement).toBe(button);
		} finally {
			row?.remove();
			clearPendingComposerFocus();
			restoreCoarsePointer();
		}
	});

	it('cancels touch-synthesized mousedown on a draggable row with zero blur and keeps ProseMirror focused across switch', async () => {
		const restoreCoarsePointer = stubCoarsePointer();
		let row: HTMLDivElement | null = null;
		try {
			const { editor, rerender } = await mountFormattedChat('Alpha one', 'chat-a', {
				'chat-b': 'Beta two',
			});
			const originalProseMirror = editor;
			const focusLosses: string[] = [];
			editor.addEventListener('blur', () => focusLosses.push('blur'));
			editor.addEventListener('focusout', () => focusLosses.push('focusout'));

			row = document.createElement('div');
			row.setAttribute('draggable', 'true');
			const button = document.createElement('button');
			button.type = 'button';
			row.appendChild(button);
			document.body.appendChild(row);

			button.addEventListener('mousedown', (event) => preserveComposerFocusOnMouseDown(event));
			let pendingSwitch: Promise<unknown> = Promise.resolve();
			button.addEventListener('click', () => {
				pendingSwitch = rerender({ selectedChatId: 'chat-b', selectedStatus: 'running' });
				restorePendingComposerFocusOnClick();
			});

			button.dispatchEvent(new Event('touchstart', { bubbles: true, cancelable: true }));
			button.dispatchEvent(new Event('touchend', { bubbles: true, cancelable: true }));
			const webkitDown = new MouseEvent('mousedown', {
				bubbles: true,
				cancelable: true,
				button: 0,
			});
			button.dispatchEvent(webkitDown);
			expect(webkitDown.defaultPrevented).toBe(true);
			expect(document.activeElement).toBe(originalProseMirror);
			expect(focusLosses).toEqual([]);

			button.click();
			await pendingSwitch;
			expect(screen.getByRole('textbox', { name: 'Formatted message' })).toBe(originalProseMirror);
			expect(document.activeElement).toBe(originalProseMirror);
			expect(focusLosses).toEqual([]);

			const touchDown = new PointerEvent('pointerdown', { pointerType: 'touch', bubbles: true });
			Object.defineProperty(touchDown, 'pointerType', { value: 'touch' });
			button.dispatchEvent(touchDown);
			button.dispatchEvent(new Event('touchstart', { bubbles: true, cancelable: true }));
			const touchUp = new PointerEvent('pointerup', { pointerType: 'touch', bubbles: true });
			Object.defineProperty(touchUp, 'pointerType', { value: 'touch' });
			button.dispatchEvent(touchUp);
			button.dispatchEvent(new Event('touchend', { bubbles: true, cancelable: true }));
			const capDown = new MouseEvent('mousedown', {
				bubbles: true,
				cancelable: true,
				button: 0,
			});
			Object.defineProperty(capDown, 'sourceCapabilities', {
				value: { firesTouchEvents: true },
			});
			button.dispatchEvent(capDown);
			expect(capDown.defaultPrevented).toBe(true);
			expect(document.activeElement).toBe(originalProseMirror);
			expect(focusLosses).toEqual([]);

			await waitFor(() =>
				expect(richEditor(originalProseMirror).state.doc.textContent).toBe('Beta two'),
			);
		} finally {
			row?.remove();
			clearPendingComposerFocus();
			restoreCoarsePointer();
		}
	});

	it('never restores chat A history via undo after switching to chat B', async () => {
		const { editor, textarea, rerender } = await mountFormattedChat('Alpha base', 'chat-a', {
			'chat-b': 'Beta body',
		});
		const rich = richEditor(editor);
		await act(() => {
			rich.commands.insertContent(' ALPHA_ONLY');
		});
		expect(textarea.value).toContain('ALPHA_ONLY');
		expect(rich.can().undo()).toBe(true);

		await rerender({ selectedChatId: 'chat-b', selectedStatus: 'running' });
		await waitFor(() => expect(editor.textContent).toContain('Beta body'));

		expect(richEditor(editor).can().undo()).toBe(false);
		expect(richEditor(editor).commands.undo()).toBe(false);
		await fireEvent.keyDown(editor, { key: 'z', ctrlKey: true });
		await fireEvent.keyDown(editor, { key: 'z', metaKey: true });

		expect(editor.textContent).toContain('Beta body');
		expect(editor.textContent).not.toContain('Alpha');
		expect(editor.textContent).not.toContain('ALPHA_ONLY');
		expect(textarea.value).not.toContain('Alpha');
	});

	it('buffers immediate user typing during pending switch without submitting and writes only to chat B', async () => {
		const { editor, textarea, onsubmit, onSteerPreferredSubmit, rerender } =
			await mountFormattedChat('Alpha base', 'chat-a', { 'chat-b': 'Beta base' });
		const pendingB = Promise.withResolvers<ReturnType<typeof parseComposerMarkdown>>();
		vi.mocked(parseComposerMarkdownInWorker).mockImplementation((request) =>
			request.source === 'Beta base'
				? pendingB.promise
				: Promise.resolve(parseComposerMarkdown(request)),
		);

		await rerender({ selectedChatId: 'chat-b', selectedStatus: 'running' });
		expect(document.activeElement).toBe(editor);
		expect(editor.getAttribute('contenteditable')).toBe('true');

		await act(() => insertViaHandleTextInput(richEditor(editor).view, 'x'));

		expect(textarea.value).toBe('Beta basex');
		expect(editor.getAttribute('contenteditable')).toBe('true');
		const sendButton = screen.getByRole<HTMLButtonElement>('button', { name: 'Send message' });
		expect(sendButton.disabled).toBe(true);
		await fireEvent.click(sendButton);
		await fireEvent.keyDown(editor, { key: 'Enter' });
		await fireEvent.keyDown(editor, { key: 'Enter', ctrlKey: true });
		await fireEvent.keyDown(editor, { key: 'Enter', metaKey: true });
		expect(onsubmit).not.toHaveBeenCalled();
		expect(onSteerPreferredSubmit).not.toHaveBeenCalled();

		pendingB.resolve(parseComposerMarkdown({ source: 'Beta base' }));
		await pendingB.promise;
		await waitFor(() => expect(textarea.value).toBe('Beta basex'));
		expect(editor.textContent).toContain('Beta basex');
		expect(editor.textContent).not.toContain('Alpha');
		await waitFor(() => expect(sendButton.disabled).toBe(false));

		await rerender({ selectedChatId: 'chat-a', selectedStatus: 'running' });
		await waitFor(() => expect(textarea.value).toBe('Alpha base'));
		await rerender({ selectedChatId: 'chat-b', selectedStatus: 'running' });
		await waitFor(() => expect(textarea.value).toBe('Beta basex'));
	});

	it('ignores stale worker parse for chat B arriving after switching onward to chat C', async () => {
		const { editor, textarea, rerender } = await mountFormattedChat('Alpha base', 'chat-a', {
			'chat-b': 'Beta base',
			'chat-c': 'Gamma **third**',
		});
		const pendingB = Promise.withResolvers<ReturnType<typeof parseComposerMarkdown>>();
		vi.mocked(parseComposerMarkdownInWorker).mockImplementation((request) => {
			if (request.source === 'Beta base') return pendingB.promise;
			return Promise.resolve(parseComposerMarkdown(request));
		});

		await rerender({ selectedChatId: 'chat-b', selectedStatus: 'running' });
		expect(document.activeElement).toBe(editor);
		await rerender({ selectedChatId: 'chat-c', selectedStatus: 'running' });

		await waitFor(() => expect(editor.textContent).toContain('Gamma third'));
		pendingB.resolve(parseComposerMarkdown({ source: 'Beta base' }));
		await pendingB.promise;
		await act(() => tick());

		expect(editor.textContent).toContain('Gamma third');
		expect(editor.textContent).not.toContain('Beta');
		expect(textarea.value).toBe('Gamma **third**');
		expect(document.activeElement).toBe(editor);
	});

	it('switches formatted -> source -> formatted and falls back to source for non-markdown chats cleanly', async () => {
		const { editor, textarea, rerender } = await mountFormattedChat('Alpha **one**', 'chat-a', {
			'chat-b': 'Beta **two**',
		});

		await rerender({ selectedChatId: 'chat-b', selectedStatus: 'running' });
		await waitFor(() => expect(editor.textContent).toContain('Beta two'));
		expect(textarea.value).toBe('Beta **two**');

		await selectMode('source');
		expect(screen.queryByRole('textbox', { name: 'Formatted message' })).toBeNull();
		expect(textarea.value).toBe('Beta **two**');

		await selectMode('formatted');
		const nextEditor = await screen.findByRole('textbox', { name: 'Formatted message' });
		await waitFor(() => expect(nextEditor.textContent).toContain('Beta two'));

		await rerender({
			executionPolicy: 'literal',
			selectedChatId: 'chat-b',
			selectedStatus: 'running',
		});
		await waitFor(() =>
			expect(screen.queryByRole('textbox', { name: 'Formatted message' })).toBeNull(),
		);
		expect(textarea.value).toBe('Beta **two**');
	});
});

describe('switch replacement and empty draft regressions', () => {
	it.each([
		{ label: 'with active IME composition', withIme: true },
		{ label: 'without IME composition', withIme: false },
	])(
		'resolves a same-chat restoreDraftIfRevision $label during a pending switch instead of hanging',
		async ({ withIme }) => {
			const restoredSource = 'Rejected **draft** restored';
			const { editor, textarea, rerender } = await mountFormattedChat('Alpha **one**', 'chat-a', {
				'chat-b': 'Beta base',
			});
			const pendingBeta = Promise.withResolvers<ReturnType<typeof parseComposerMarkdown>>();
			let betaCalls = 0;
			vi.mocked(parseComposerMarkdownInWorker).mockImplementation((request) => {
				if (request.source === 'Beta base' || request.source === 'Beta baseka') {
					betaCalls += 1;
					return pendingBeta.promise;
				}
				return Promise.resolve(parseComposerMarkdown(request));
			});
			const restoreSpy = vi
				.spyOn(ComposerState.prototype, 'restoreDraft')
				.mockImplementation(function (this: ComposerState, chatId: string) {
					this.restoreDraftIfRevision(chatId, this.draftRevision(chatId), restoredSource, []);
				});
			try {
				await rerender({ selectedChatId: 'chat-b', selectedStatus: 'running' });
				await waitFor(() => expect(betaCalls).toBe(1));
				expect(sendButtonDisabled()).toBe(true);
				expect(document.activeElement).toBe(editor);

				if (withIme) {
					dispatchComposition(editor, 'compositionstart');
					domSetParagraphText(richEditor(editor).view, 'ka');
					await waitFor(() => expect(textarea.value).toBe('Beta baseka'));
					expect(richEditor(editor).view.composing).toBe(true);
				}

				await act(() => {
					fireEvent.click(screen.getByTestId('restore-draft'));
				});
				dispatchComposition(editor, 'compositionend', 'ka');

				await waitFor(() => expect(sendButtonDisabled()).toBe(false));
				await waitFor(() => expect(editor.textContent).toContain('Rejected draft restored'));
				expect(richEditor(editor).state.doc.textContent).toBe('Rejected draft restored');
				expect(textarea.value).toBe(restoredSource);
				expect(screen.getByRole('textbox', { name: 'Formatted message' })).toBe(editor);
				expect(richEditor(editor).view.composing).toBe(false);
				expect(document.activeElement).toBe(editor);

				await act(() => insertViaHandleTextInput(richEditor(editor).view, '!'));
				await waitFor(() => expect(textarea.value).toBe('Rejected **draft** restored!'));

				pendingBeta.resolve(parseComposerMarkdown({ source: 'Beta base' }));
				await pendingBeta.promise;
				await settle(60);
				expect(textarea.value).toBe('Rejected **draft** restored!');
				expect(editor.textContent).toContain('Rejected draft restored!');
			} finally {
				restoreSpy.mockRestore();
			}
		},
	);

	it('keeps empty chat B text out of empty chat C across consecutive empty switches on the same ProseMirror node', async () => {
		const { editor, textarea, rerender } = await mountFormattedChat('Alpha **one**', 'chat-a', {
			'chat-b': '',
			'chat-c': '',
		});
		const monitor = monitorComposerFocus(editor);
		try {
			await rerender({ selectedChatId: 'chat-b', selectedStatus: 'running' });
			await waitFor(() => expect(richEditor(editor).state.doc.textContent).toBe(''));
			expect(textarea.value).toBe('');

			await act(() => insertViaHandleTextInput(richEditor(editor).view, 'typed in B'));
			await waitFor(() => expect(textarea.value).toBe('typed in B'));
			expect(richEditor(editor).state.doc.textContent).toBe('typed in B');

			await rerender({ selectedChatId: 'chat-c', selectedStatus: 'running' });
			await waitFor(() => expect(textarea.value).toBe(''));
			await settle();
			expect(screen.getByRole('textbox', { name: 'Formatted message' })).toBe(editor);
			expect(richEditor(editor).state.doc.textContent).toBe('');
			expect(editor.textContent).toBe('');
			expect(document.activeElement).toBe(editor);
			expect(monitor.blurEvents).toEqual([]);
		} finally {
			monitor.stop();
		}
	});

	it('keeps an empty-draft first visit mounted and focused when a restore request arrives after $effect.pre', async () => {
		const { editor, textarea, rerender } = await mountFormattedChat('Alpha **one**', 'chat-a', {
			'chat-b': '',
		});
		const monitor = monitorComposerFocus(editor);
		try {
			await rerender({ selectedChatId: 'chat-b', selectedStatus: 'running' });
			await tick();
			expect(screen.getByRole('textbox', { name: 'Formatted message' })).toBe(editor);
			expect(richEditor(editor).state.doc.textContent).toBe('');
			expect(document.activeElement).toBe(editor);

			await act(() => {
				fireEvent.click(screen.getByTestId('restore-draft'));
			});
			await tick();
			await settle();

			expect(screen.getByRole('textbox', { name: 'Formatted message' })).toBe(editor);
			expect(richEditor(editor).state.doc.textContent).toBe('');
			expect(textarea.value).toBe('');
			expect(document.activeElement).toBe(editor);
			expect(monitor.blurEvents).toEqual([]);

			await act(() => insertViaHandleTextInput(richEditor(editor).view, 'fresh'));
			await waitFor(() => expect(textarea.value).toBe('fresh'));
		} finally {
			monitor.stop();
		}
	});

	function sendButtonDisabled(): boolean {
		return screen.getByRole<HTMLButtonElement>('button', { name: 'Send message' }).disabled;
	}
});

describe('pending switch input buffering and guard rails', () => {
	it('keeps Beta base alongside typed x, pasted text, and Shift+Enter across an A -> B -> A -> B round trip', async () => {
		const { textarea, editor, onsubmit, onSteerPreferredSubmit, rerender } = await mountAWithB(
			'Beta base',
			'Beta base',
		);

		await rerender({ selectedChatId: 'chat-b', selectedStatus: 'running' });
		await waitFor(() =>
			expect(
				(screen.getByRole('button', { name: 'Send message' }) as HTMLButtonElement).disabled,
			).toBe(true),
		);

		expect(screen.getByRole('textbox', { name: 'Formatted message' })).toBe(editor);
		expect(editor.getAttribute('contenteditable')).toBe('true');
		expect(document.activeElement).toBe(editor);
		expect(
			(screen.getByRole('button', { name: 'Send message' }) as HTMLButtonElement).disabled,
		).toBe(true);

		await act(() => insertViaHandleTextInput(richEditor(editor).view, 'x'));
		const transfer = new DataTransfer();
		transfer.setData('text/plain', 'pasted');
		await fireEvent.paste(editor, { clipboardData: transfer });
		await fireEvent.keyDown(editor, { key: 'Enter', shiftKey: true });
		await waitFor(() => expect(textarea.value).toContain('pasted'));
		await act(() => tick());

		expect(textarea.value).toContain('Beta base');
		expect(textarea.value).toContain('x');
		expect(textarea.value).toContain('pasted');
		expect(textarea.value).toContain('\n');
		expect(onsubmit).not.toHaveBeenCalled();
		expect(onSteerPreferredSubmit).not.toHaveBeenCalled();

		await rerender({ selectedChatId: 'chat-a', selectedStatus: 'running' });
		await act(() => tick());
		await rerender({ selectedChatId: 'chat-b', selectedStatus: 'running' });
		await waitFor(() => expect(textarea.value).toContain('pasted'));

		expect(textarea.value).toContain('Beta base');
		expect(textarea.value).toContain('x');
		expect(textarea.value).toContain('pasted');
	});

	it('appends buffered input to source textarea and focuses textarea when worker returns null', async () => {
		const { textarea, editor, pending, rerender } = await mountAWithB('Beta base', 'Beta base');

		await rerender({ selectedChatId: 'chat-b' });
		await rerender({ focusRequestToken: 1 });
		await waitFor(() =>
			expect(document.activeElement?.classList.contains('ProseMirror')).toBe(true),
		);
		await act(() => insertViaHandleTextInput(richEditor(editor).view, 'x'));
		await waitFor(() => expect(textarea.value).toContain('Beta basex'));
		expect(document.activeElement).not.toBe(document.body);

		vi.mocked(parseComposerMarkdownInWorker).mockResolvedValue(null);
		pending.resolve(null);
		await pending.promise;
		await waitFor(() => expect(document.activeElement).toBe(textarea));

		expect(textarea.value).toContain('Beta base');
		expect(textarea.value).toContain('Beta basex');
		expect(document.activeElement).toBe(textarea);
		expect(textarea.closest('[hidden]')).toBeNull();
	});

	it('falls back to textarea and focuses it for an unparseable reference-link draft', async () => {
		const refSource = 'see [ref]\n\n[ref]: https://example.test/path';
		const { rerender } = await mountAWithB(refSource, undefined);
		vi.mocked(parseComposerMarkdownInWorker).mockImplementation(async (request) =>
			parseComposerMarkdown(request),
		);

		const plain = document.querySelector<HTMLTextAreaElement>('[data-composer-plain-input]')!;
		await rerender({ selectedChatId: 'chat-b', selectedStatus: 'running' });
		await waitFor(() => expect(document.activeElement).toBe(plain));
		expect(plain.value).toBe(refSource);
		expect(plain.closest('[hidden]')).toBeNull();
		expect(screen.queryByRole('textbox', { name: 'Formatted message' })).toBeNull();
	});

	it('focuses textarea when an oversized >32KB draft loads lazily mid-switch', async () => {
		const bigKey = chatDraftStorageKey('chat-b');
		try {
			vi.mocked(parseComposerMarkdownInWorker).mockImplementation(async (request) =>
				parseComposerMarkdown(request),
			);
			const rendered = render(PromptComposerTestHost, {
				selectedChatId: 'chat-a',
				selectedStatus: 'running',
				initialDrafts: { 'chat-a': 'Alpha' },
				onsubmit: vi.fn(),
			});
			const plain = document.querySelector<HTMLTextAreaElement>('[data-composer-plain-input]')!;
			await fireEvent.input(plain, { target: { value: 'Alpha' } });
			await selectMode('formatted');
			const editor = await screen.findByRole('textbox', { name: 'Formatted message' });
			await waitFor(() => expect(document.activeElement).toBe(editor));

			localStorage.setItem(bigKey, 'z'.repeat(33_000));
			await rendered.rerender({ selectedChatId: 'chat-b', selectedStatus: 'running' });
			const stillProseMirror = screen.queryByRole('textbox', { name: 'Formatted message' });
			expect(stillProseMirror).toBe(editor);
			expect(document.activeElement).toBe(editor);

			const clickPromise = fireEvent.click(screen.getByTestId('restore-draft'));
			editor.focus({ preventScroll: true });
			await clickPromise;
			await waitFor(() => expect(document.activeElement).toBe(plain));
			expect(plain.value.length).toBe(33_000);
			expect(plain.closest('[hidden]')).toBeNull();
			expect(screen.queryByRole('textbox', { name: 'Formatted message' })).toBeNull();
		} finally {
			localStorage.removeItem(bigKey);
		}
	});

	it('restores Formatted mode after tab is hidden and revealed mid-parse', async () => {
		const { rerender, pending } = await mountAWithB('Beta **base**', 'Beta **base**');

		await rerender({ selectedChatId: 'chat-b', selectedStatus: 'running' });
		await fireEvent.click(screen.getByTestId('restore-draft'));
		await act(() => tick());
		await rerender({ isVisible: false });

		await act(() => pending.resolve(parseComposerMarkdown({ source: 'Beta **base**' })));
		await act(() => tick());
		vi.mocked(parseComposerMarkdownInWorker).mockImplementation(async (request) =>
			parseComposerMarkdown(request),
		);
		await rerender({ isVisible: true });

		const formatted = await screen.findByRole('textbox', { name: 'Formatted message' });
		expect(formatted).toBeTruthy();
		expect(formatted.textContent).toContain('Beta base');
		expect(formatted.querySelector('strong')?.textContent).toBe('base');
	});

	it.each([
		{ source: 'Use `foo`', typed: ' bar', expected: 'Use `foo` bar' },
		{ source: 'Ship **two**', typed: 'X', expected: 'Ship **two**X' },
	])(
		'types $typed after trailing marks in $source outside the mark',
		async ({ source, typed, expected }) => {
			const { textarea, editor, rerender } = await mountAWithB(source, undefined);
			vi.mocked(parseComposerMarkdownInWorker).mockImplementation(async (request) =>
				parseComposerMarkdown(request),
			);

			await rerender({ selectedChatId: 'chat-b', selectedStatus: 'running' });
			await waitFor(() =>
				expect(editor.textContent).toContain(source.includes('foo') ? 'foo' : 'two'),
			);
			expect(parseComposerMarkdownInWorker).toHaveBeenCalledWith(
				expect.objectContaining({ source, caret: source.length }),
				expect.any(AbortSignal),
			);

			await act(() => insertViaHandleTextInput(richEditor(editor).view, typed));
			await waitFor(() => expect(textarea.value).toBe(expected));
		},
	);

	it('cancels trusted Enter submissions while switch parse is pending and preserves the exact buffer', async () => {
		const { textarea, editor, onsubmit, onSteerPreferredSubmit, rerender } = await mountAWithB(
			'Beta base',
			'Beta base',
		);

		await rerender({ selectedChatId: 'chat-b' });
		await waitFor(() =>
			expect(
				(screen.getByRole('button', { name: 'Send message' }) as HTMLButtonElement).disabled,
			).toBe(true),
		);
		await fireEvent.click(screen.getByRole('button', { name: 'Send message' }));
		const workerCallsBeforeEnter = vi.mocked(parseComposerMarkdownInWorker).mock.calls.length;

		const pressTrustedEnter = async (modifiers: KeyboardEventInit = {}) => {
			const event = new KeyboardEvent('keydown', {
				key: 'Enter',
				keyCode: 13,
				bubbles: true,
				cancelable: true,
				...modifiers,
			});
			Object.defineProperty(event, 'isTrusted', { value: true });
			await act(() => {
				editor.dispatchEvent(event);
			});
			return event;
		};

		const plainEnter = await pressTrustedEnter();
		const ctrlEnter = await pressTrustedEnter({ ctrlKey: true });
		const cmdEnter = await pressTrustedEnter({ metaKey: true });

		expect(plainEnter.defaultPrevented).toBe(true);
		expect(ctrlEnter.defaultPrevented).toBe(true);
		expect(cmdEnter.defaultPrevented).toBe(true);
		expect(textarea.value).toBe('Beta base');
		expect(parseComposerMarkdownInWorker).toHaveBeenCalledTimes(workerCallsBeforeEnter);

		await act(() => insertViaHandleTextInput(richEditor(editor).view, 'x'));
		await waitFor(() => expect(textarea.value).toBe('Beta basex'));
		expect(onsubmit).not.toHaveBeenCalled();
		expect(onSteerPreferredSubmit).not.toHaveBeenCalled();
	});

	it('commits DOM-mutated IME text through compositionend + readDOMChange without double-append', async () => {
		const { textarea, editor, pending, rerender } = await mountAWithB('Beta base', 'Beta base');

		await rerender({ selectedChatId: 'chat-b' });
		await waitFor(() =>
			expect(
				(screen.getByRole('button', { name: 'Send message' }) as HTMLButtonElement).disabled,
			).toBe(true),
		);

		dispatchComposition(editor, 'compositionstart');
		domSetParagraphText(richEditor(editor).view, 'IME');
		const end = new CompositionEvent('compositionend', { bubbles: true });
		Object.defineProperty(end, 'data', { value: 'IME' });
		editor.dispatchEvent(end);
		await waitFor(() => expect(textarea.value).toBe('Beta baseIME'));

		expect(textarea.value).toBe('Beta baseIME');

		pending.resolve(parseComposerMarkdown({ source: 'Beta base' }));
		await pending.promise;
		await waitFor(() => expect(editor.textContent).toBe('Beta baseIME'));
		expect(textarea.value).toBe('Beta baseIME');
		expect(editor.textContent).toBe('Beta baseIME');
	});
});

describe('focus delivery caret-at-end scroll guard', () => {
	const flushFocusDelivery = () =>
		act(async () => {
			await nextFrame();
			await nextFrame();
		});
	it('keeps scroll position on focus request when textarea caret is at offset 0 and scrolls when at end', async () => {
		const { rerender } = render(PromptComposerTestHost, {
			selectedChatId: 'scroll-textarea',
			selectedStatus: 'running',
		});
		const input = screen.getByRole<HTMLTextAreaElement>('textbox');
		await fireEvent.input(input, { target: { value: 'x'.repeat(500) } });
		Object.defineProperty(input, 'scrollHeight', { configurable: true, get: () => 900 });
		input.focus();
		input.setSelectionRange(0, 0);
		input.scrollTop = 0;

		await rerender({ selectedChatId: 'scroll-textarea', focusRequestToken: 1 });
		await flushFocusDelivery();
		expect(input.scrollTop).toBe(0);

		input.setSelectionRange(input.value.length, input.value.length);
		await rerender({ selectedChatId: 'scroll-textarea', focusRequestToken: 2 });
		await flushFocusDelivery();
		expect(input.scrollTop).toBe(900);
	});

	it('keeps formatted scroll position when caret is at doc start and scrolls when at end', async () => {
		const { editor, rerender } = await formatted({
			source: 'Line one\n\n'.repeat(40) + 'End line',
		});
		const scroller = editor.closest('[data-composer-markdown-editor]') as HTMLElement;
		Object.defineProperty(scroller, 'scrollHeight', { configurable: true, get: () => 900 });

		richEditor(editor).commands.setTextSelection(1);
		editor.focus();
		scroller.scrollTop = 0;
		await rerender({ focusRequestToken: 1 });
		await flushFocusDelivery();
		expect(scroller.scrollTop).toBe(0);

		scroller.scrollTop = 0;
		await rerender({ focusRequestToken: 2 });
		await flushFocusDelivery();
		expect(scroller.scrollTop).toBe(0);

		const endPos = richEditor(editor).state.doc.content.size - 1;
		richEditor(editor).commands.setTextSelection(endPos);
		await rerender({ focusRequestToken: 3 });
		await waitFor(() => expect(scroller.scrollTop).toBe(900));
	});
});

describe('round 2 pending switch DOM input, IME, mentions, and deadlines', () => {
	it('replaces buffer from full placeholder text on Backspace/Delete so deletions never desync', async () => {
		const { plain, pending, editor } = await pendingSwitchB();
		const view = richEditor(editor).view;

		await act(() => insertViaHandleTextInput(view, 'x'));
		await act(() => insertViaHandleTextInput(view, 'y'));
		expect(plain.value).toBe('Beta basexy');

		domSetParagraphText(view, 'x');
		await waitFor(() => expect(plain.value).toBe('Beta basex'));

		await act(() => {
			view.dispatch(view.state.tr.delete(view.state.selection.from - 1, view.state.selection.from));
		});
		await settle();
		expect(plain.value).toBe('Beta base');

		pending.resolve(parseComposerMarkdown({ source: 'Beta base' }));
		await pending.promise;
		await waitFor(() => expect(plain.value).toBe('Beta base'));
	});

	it('applies iPad autocorrect replacement teh -> the during pending parse on source fallback', async () => {
		const { plain, pending, editor } = await pendingSwitchB('Beta base ');
		const view = richEditor(editor).view;

		for (const char of 'teh') await act(() => insertViaHandleTextInput(view, char));
		domSetParagraphText(view, 'the');
		await waitFor(() => expect(plain.value).toBe('Beta base the'));

		pending.resolve(parseComposerMarkdown({ source: 'Beta base ' }));
		await pending.promise;
		await settle();
		expect(plain.value).toBe('Beta base the');
		expect(editor.textContent).toBe('Beta base the');
	});

	it('keeps mid-buffer insertion and drop in exact text order via full placeholder sync', async () => {
		const { plain, pending, editor } = await pendingSwitchB();
		const view = richEditor(editor).view;

		await act(() => insertViaHandleTextInput(view, 'xy'));
		await act(() => {
			view.dispatch(view.state.tr.setSelection(TextSelection.create(view.state.doc, 2)));
			insertViaHandleTextInput(view, 'M');
		});
		expect(plain.value).toBe('Beta basexMy');

		const posSpy = vi.spyOn(view, 'posAtCoords').mockReturnValue({ pos: 1, inside: 0 });
		const transfer = new DataTransfer();
		transfer.setData('text/plain', 'P');
		const dropEvent = new DragEvent('drop', { bubbles: true, cancelable: true });
		Object.defineProperty(dropEvent, 'clientX', { value: 12 });
		Object.defineProperty(dropEvent, 'clientY', { value: 8 });
		Object.defineProperty(dropEvent, 'dataTransfer', { value: transfer });
		await act(() => {
			editor.dispatchEvent(dropEvent);
		});

		expect(posSpy).toHaveBeenCalledWith({ left: 12, top: 8 });
		posSpy.mockRestore();
		expect(plain.value).toBe('Beta basePxMy');

		pending.resolve(parseComposerMarkdown({ source: 'Beta base' }));
		await pending.promise;
		await waitFor(() => expect(plain.value).toBe('Beta basePxMy'));
		expect(richEditor(editor).state.doc.textContent).toBe('Beta basePxMy');
	});

	it('ignores late compositionend from chat A after A -> B document swap', async () => {
		const { textarea: plain, editor, rerender } = await mountAWithB('Beta **two**');

		dispatchComposition(editor, 'compositionstart');
		expect(richEditor(editor).view.composing).toBe(true);
		await rerender({ selectedChatId: 'chat-b' });
		await waitFor(() => expect(editor.textContent).toBe('Beta two'));

		dispatchComposition(editor, 'compositionend', 'A_ONLY');
		await settle();

		expect(richEditor(editor).view.composing).toBe(false);
		expect(editor.textContent).toBe('Beta two');
		expect(plain.value).toBe('Beta **two**');
	});

	it('defers worker apply while chat B composition is active until compositionend commits', async () => {
		const { plain, editor, pending } = await pendingSwitchB();
		dispatchComposition(editor, 'compositionstart');
		domSetParagraphText(richEditor(editor).view, 'ka');
		await settle();

		await act(() => pending.resolve(parseComposerMarkdown({ source: 'Beta base' })));
		await settle();

		expect(richEditor(editor).state.doc.textContent).toBe('ka');
		expect(plain.value).toBe('Beta baseka');

		dispatchComposition(editor, 'compositionend', 'ka');
		await settle();

		expect(plain.value).toBe('Beta baseka');
		expect(editor.textContent).toBe('Beta baseka');
	});

	it('suppresses file mentions during pending switch and clears mentions on swap', async () => {
		const filesSpy = vi
			.spyOn(filesApi, 'getFileList')
			.mockResolvedValue([
				{ name: 'a.ts', path: 'src/a.ts', relativePath: 'src/a.ts', type: 'file' } as never,
			]);
		try {
			const { plain, editor, pending } = await pendingSwitchB();

			await act(() => insertViaHandleTextInput(richEditor(editor).view, ' @src'));
			await settle();

			expect(document.querySelector('[role="listbox"]')).toBeNull();
			expect(filesSpy).not.toHaveBeenCalled();
			expect(plain.value).toContain('Beta base @src');

			pending.resolve(parseComposerMarkdown({ source: 'Beta base' }));
			await pending.promise;
			await settle(300);

			expect(document.querySelector('[role="listbox"]')).toBeNull();
			expect(plain.value).toBe('Beta base @src');
			expect(editor.textContent).toBe('Beta base @src');
		} finally {
			filesSpy.mockRestore();
		}
	});

	it('falls back cleanly to Source when worker startup stalls past the 3s switch deadline', async () => {
		vi.mocked(parseComposerMarkdownInWorker).mockImplementation(async (request) =>
			parseComposerMarkdown(request),
		);
		const onsubmit = vi.fn();
		const { rerender } = render(PromptComposerTestHost, {
			selectedChatId: 'chat-a',
			selectedStatus: 'running',
			initialDrafts: { 'chat-a': 'Alpha', 'chat-b': 'Beta base' },
			onsubmit,
		});
		const plain = document.querySelector<HTMLTextAreaElement>('[data-composer-plain-input]')!;
		await fireEvent.input(plain, { target: { value: 'Alpha' } });
		await selectMode('formatted');
		const editor = await screen.findByRole('textbox', { name: 'Formatted message' });
		await waitFor(() => expect(document.activeElement).toBe(editor));

		let capturedSignal: AbortSignal | undefined;
		vi.mocked(parseComposerMarkdownInWorker).mockImplementation((_request, signal) => {
			capturedSignal = signal;
			return new Promise(() => {});
		});

		try {
			vi.useFakeTimers();
			const switchPromise = rerender({ selectedChatId: 'chat-b' });
			await vi.advanceTimersByTimeAsync(0);
			await switchPromise;
			expect(capturedSignal).toBeDefined();
			expect(capturedSignal?.aborted).toBe(false);
			expect(
				(screen.getByRole('button', { name: 'Send message' }) as HTMLButtonElement).disabled,
			).toBe(true);

			await act(async () => {
				await vi.advanceTimersByTimeAsync(3_000);
			});

			expect(capturedSignal?.aborted).toBe(true);
			expect(screen.queryByRole('textbox', { name: 'Formatted message' })).toBeNull();
			expect(plain.value).toBe('Beta base');
			expect(plain.closest('[hidden]')).toBeNull();
			expect(document.activeElement).toBe(plain);
			expect(onsubmit).not.toHaveBeenCalled();
		} finally {
			vi.useRealTimers();
		}
	});

	it('keeps pending editor mounted when the 3s deadline crosses mid-composition and falls back once on commit', async () => {
		vi.mocked(parseComposerMarkdownInWorker).mockImplementation(async (request) =>
			parseComposerMarkdown(request),
		);
		const { rerender } = render(PromptComposerTestHost, {
			selectedChatId: 'chat-a',
			selectedStatus: 'running',
			initialDrafts: { 'chat-a': 'Alpha', 'chat-b': 'Beta base' },
			onsubmit: vi.fn(),
		});
		const plain = document.querySelector<HTMLTextAreaElement>('[data-composer-plain-input]')!;
		await fireEvent.input(plain, { target: { value: 'Alpha' } });
		await selectMode('formatted');
		const editor = await screen.findByRole('textbox', { name: 'Formatted message' });
		await waitFor(() => expect(document.activeElement).toBe(editor));

		const signals: AbortSignal[] = [];
		vi.mocked(parseComposerMarkdownInWorker).mockImplementation((_request, signal) => {
			if (signal) signals.push(signal);
			return new Promise(() => {});
		});

		try {
			vi.useFakeTimers();
			const switchPromise = rerender({ selectedChatId: 'chat-b' });
			await act(async () => {
				await vi.advanceTimersByTimeAsync(0);
				await switchPromise;
			});
			expect(signals).toHaveLength(1);
			const workerCallsAtSwitch = vi.mocked(parseComposerMarkdownInWorker).mock.calls.length;
			expect(signals[0].aborted).toBe(false);
			expect(plain.value).toBe('Beta base');

			dispatchComposition(editor, 'compositionstart');
			expect(richEditor(editor).view.composing).toBe(true);
			domSetParagraphText(richEditor(editor).view, 'ka');
			await act(async () => {
				await vi.advanceTimersByTimeAsync(2_900);
			});
			expect(plain.value).toBe('Beta baseka');
			expect(signals[0].aborted).toBe(false);

			await act(async () => {
				await vi.advanceTimersByTimeAsync(200);
			});
			expect(signals[0].aborted).toBe(true);
			expect(screen.getByRole('textbox', { name: 'Formatted message' })).toBe(editor);
			expect(plain.closest('[hidden]')).not.toBeNull();

			domSetParagraphText(richEditor(editor).view, 'かな');
			await act(async () => {
				await vi.advanceTimersByTimeAsync(0);
			});
			expect(screen.getByRole('textbox', { name: 'Formatted message' })).toBe(editor);
			expect(plain.value).toBe('Beta baseかな');

			const end = new CompositionEvent('compositionend', { bubbles: true, cancelable: true });
			Object.defineProperty(end, 'data', { value: 'かな' });
			editor.dispatchEvent(end);
			await act(async () => {
				await vi.advanceTimersByTimeAsync(50);
				await tick();
			});

			expect(screen.queryByRole('textbox', { name: 'Formatted message' })).toBeNull();
			expect(plain.closest('[hidden]')).toBeNull();
			expect(plain.value).toBe('Beta baseかな');

			await act(async () => {
				await vi.advanceTimersByTimeAsync(5_000);
				await tick();
			});
			expect(plain.value).toBe('Beta baseかな');
			expect(parseComposerMarkdownInWorker).toHaveBeenCalledTimes(workerCallsAtSwitch);
		} finally {
			vi.useRealTimers();
		}
	});

	it('preserves focus on textarea when switching formatted chat A to a literal chat B', async () => {
		vi.mocked(parseComposerMarkdownInWorker).mockImplementation(async (request) =>
			parseComposerMarkdown(request),
		);
		const { rerender } = render(PromptComposerTestHost, {
			selectedChatId: 'chat-a',
			selectedStatus: 'running',
			initialDrafts: { 'chat-a': 'Alpha', 'chat-b': 'Beta' },
			onsubmit: vi.fn(),
		});
		const plain = document.querySelector<HTMLTextAreaElement>('[data-composer-plain-input]')!;
		await fireEvent.input(plain, { target: { value: 'Alpha' } });
		await selectMode('formatted');
		const editor = await screen.findByRole('textbox', { name: 'Formatted message' });
		await waitFor(() => expect(document.activeElement).toBe(editor));

		await rerender({ selectedChatId: 'chat-b', executionPolicy: 'literal' });
		await settle();

		expect(document.activeElement).toBe(plain);
		expect(plain.closest('[hidden]')).toBeNull();
	});

	it('scrolls a long bullet-list document to bottom when caret is at end of last item, not mid-list', async () => {
		const { editor, rerender } = await formatted({
			source: 'Intro\n\n- first item\n- last item',
		});
		const scroller = editor.closest('[data-composer-markdown-editor]') as HTMLElement;
		Object.defineProperty(scroller, 'scrollHeight', { configurable: true, get: () => 900 });
		const rich = richEditor(editor);

		const endPos = Selection.atEnd(rich.state.doc).from;
		const firstItemPos = 5;
		rich.commands.setTextSelection(firstItemPos);
		editor.focus();
		scroller.scrollTop = 0;
		await rerender({ focusRequestToken: 1 });
		await settle();
		expect(scroller.scrollTop).toBe(0);

		scroller.scrollTop = 0;
		await rerender({ focusRequestToken: 2 });
		await settle();
		expect(scroller.scrollTop).toBe(0);

		rich.commands.setTextSelection(endPos);
		expect(endPos).toBeLessThan(rich.state.doc.content.size - 1);
		await rerender({ focusRequestToken: 3 });
		await settle();
		expect(scroller.scrollTop).toBe(900);
	});
	describe('round 3 polish regressions', () => {
		it.each([
			['Beta base ', '**b** '],
			['Beta base ', '`c` '],
			['Beta base\n', '- item'],
			['Beta base\n', '# head'],
		] as const)(
			'types %j then %j during pending switch without input rules stripping markers',
			async (draft, typed) => {
				const { plain, pending, editor } = await pendingSwitchB(draft);
				const view = richEditor(editor).view;

				for (const char of typed) {
					await act(() => insertViaHandleTextInput(view, char));
				}
				await settle();

				expect(plain.value).toBe(draft + typed);
				expect(view.state.doc.textContent).toBe(typed);

				vi.mocked(parseComposerMarkdownInWorker).mockResolvedValue(null);
				await act(async () => {
					pending.resolve(null);
					await pending.promise;
				});
				await settle(80);

				expect(plain.value).toBe(draft + typed);
				expect(plain.closest('[hidden]')).toBeNull();
				expect(screen.queryByRole('textbox', { name: 'Formatted message' })).toBeNull();
			},
		);

		it('preserves IME candidate replacement text when null worker fallback resolves mid-composition', async () => {
			const { plain, pending, editor } = await pendingSwitchB('Beta base ');
			const view = richEditor(editor).view;

			dispatchComposition(editor, 'compositionstart', '', true);
			domSetParagraphText(view, 'ka');
			await settle();
			expect(plain.value).toBe('Beta base ka');

			vi.mocked(parseComposerMarkdownInWorker).mockResolvedValue(null);
			await act(async () => {
				pending.resolve(null);
				await pending.promise;
			});
			await settle();
			expect(screen.getByRole('textbox', { name: 'Formatted message' })).toBe(editor);

			domSetParagraphText(view, 'か');
			await settle();
			expect(plain.value).toBe('Beta base か');

			dispatchComposition(editor, 'compositionend', 'か');
			await settle(80);

			expect(plain.value).toBe('Beta base か');
			expect(plain.closest('[hidden]')).toBeNull();
			expect(screen.queryByRole('textbox', { name: 'Formatted message' })).toBeNull();
		});

		it.each([true, false])(
			'keeps first IME input after a null parse on a reference-link draft (settled before end=%s)',
			async (settledBeforeEnd) => {
				const base = 'see [x]\n\n[x]: https://example.test/a';
				const { plain, pending, editor } = await pendingSwitchB(base);
				const view = richEditor(editor).view;

				dispatchComposition(editor, 'compositionstart', '', true);
				await act(async () => {
					pending.resolve(null);
					await pending.promise;
				});
				await settle();
				expect(plain.value).toBe(base);

				domSetParagraphText(view, 'ka');
				if (settledBeforeEnd) await settle();
				dispatchComposition(editor, 'compositionend', 'ka');
				await settle(80);

				expect(plain.value).toBe(`${base}ka`);
				expect(plain.closest('[hidden]')).toBeNull();
				expect(screen.queryByRole('textbox', { name: 'Formatted message' })).toBeNull();
			},
		);

		it.each([false, true])(
			'blocks foreign compositionupdate/end after swap (DOM mutation=%s) and keeps Enter submitting',
			async (withDomMutation) => {
				vi.mocked(parseComposerMarkdownInWorker).mockImplementation(async (request) =>
					parseComposerMarkdown(request),
				);
				const onsubmit = vi.fn();
				const rendered = render(PromptComposerTestHost, {
					selectedChatId: 'chat-a',
					selectedStatus: 'running',
					initialDrafts: { 'chat-a': 'Alpha', 'chat-b': 'Beta' },
					onsubmit,
				});
				const plain = document.querySelector<HTMLTextAreaElement>('[data-composer-plain-input]')!;
				await fireEvent.input(plain, { target: { value: 'Alpha' } });
				await selectMode('formatted');
				const editor = await screen.findByRole('textbox', { name: 'Formatted message' });
				await waitFor(() => expect(document.activeElement).toBe(editor));

				dispatchComposition(editor, 'compositionstart', 'k', true);
				expect(richEditor(editor).view.composing).toBe(true);

				await rendered.rerender({ selectedChatId: 'chat-b' });
				await waitFor(() => expect(editor.textContent).toBe('Beta'));
				await settle();

				const view = richEditor(editor).view;
				if (withDomMutation) domSetParagraphText(view, 'A_ONLY');
				dispatchComposition(editor, 'compositionupdate', 'A_ONLY', true);
				await settle();

				expect(view.composing).toBe(false);
				expect(view.state.doc.textContent).not.toContain('A_ONLY');
				expect(editor.textContent).toBe('Beta');

				dispatchComposition(editor, 'compositionend', 'A_ONLY');
				await waitFor(() => expect(view.state.doc.textContent).toBe('Beta'));
				await act(() => tick());

				expect(view.composing).toBe(false);
				expect(view.state.doc.textContent).not.toContain('A_ONLY');
				expect(editor.textContent).toBe('Beta');
				expect(plain.value).toBe('Beta');

				const enter = new KeyboardEvent('keydown', {
					key: 'Enter',
					keyCode: 13,
					bubbles: true,
					cancelable: true,
				});
				Object.defineProperty(enter, 'isTrusted', { value: true });
				await act(() => {
					editor.dispatchEvent(enter);
				});
				await settle();

				await waitFor(() => expect(onsubmit).toHaveBeenCalledTimes(1));
			},
		);

		it('exposes a live caret-at-end probe on the formatted DOM target and cleans it up on unmount', async () => {
			const { editor, unmount } = await formatted({
				source: 'Intro\n\n- first item\n- last item',
			});
			const target = editor as ComposerCaretEndTarget;
			expect(typeof target.composerCaretAtEnd).toBe('function');

			const rich = richEditor(editor);
			const endPos = Selection.atEnd(rich.state.doc).from;
			rich.commands.setTextSelection(endPos);
			expect(target.composerCaretAtEnd?.()).toBe(true);

			rich.commands.setTextSelection(5);
			expect(target.composerCaretAtEnd?.()).toBe(false);

			unmount();
			expect(target.composerCaretAtEnd).toBeUndefined();
		});
	});
	describe('round 4 foreign composition and caret resume regressions', () => {
		it.each([false, true])(
			'blocks full W3C foreign composition order without polluting B (worker held=%s)',
			async (workerHeld) => {
				vi.mocked(parseComposerMarkdownInWorker).mockImplementation(async (request) =>
					parseComposerMarkdown(request),
				);
				const onsubmit = vi.fn();
				const rendered = render(PromptComposerTestHost, {
					selectedChatId: 'chat-a',
					selectedStatus: 'running',
					initialDrafts: { 'chat-a': 'Alpha', 'chat-b': 'Beta' },
					onsubmit,
				});
				const plain = document.querySelector<HTMLTextAreaElement>('[data-composer-plain-input]')!;
				await fireEvent.input(plain, { target: { value: 'Alpha' } });
				await selectMode('formatted');
				const editor = await screen.findByRole('textbox', { name: 'Formatted message' });
				await waitFor(() => expect(document.activeElement).toBe(editor));

				const pending = Promise.withResolvers<ReturnType<typeof parseComposerMarkdown>>();
				vi.mocked(parseComposerMarkdownInWorker).mockImplementation((request) =>
					workerHeld && request.source === 'Beta'
						? pending.promise
						: Promise.resolve(parseComposerMarkdown(request)),
				);

				editor.focus();
				dispatchComposition(editor, 'compositionstart', '', true);
				const view = richEditor(editor).view;
				expect(view.composing).toBe(true);

				await rendered.rerender({ selectedChatId: 'chat-b' });
				await settle();
				if (!workerHeld) {
					await waitFor(() => expect(editor.textContent).toBe('Beta'));
					await settle();
				}

				const keydown = new KeyboardEvent('keydown', {
					key: 'Process',
					keyCode: 229,
					bubbles: true,
					cancelable: true,
				});
				Object.defineProperty(keydown, 'isComposing', { value: true });
				editor.dispatchEvent(keydown);

				dispatchComposition(editor, 'compositionupdate', 'ALPHA', true);

				const InputEventCtor =
					typeof InputEvent === 'function' ? InputEvent : (Event as unknown as typeof InputEvent);
				const before = new InputEventCtor('beforeinput', {
					bubbles: true,
					cancelable: true,
				});
				Object.defineProperty(before, 'inputType', { value: 'insertCompositionText' });
				Object.defineProperty(before, 'isComposing', { value: true });
				editor.dispatchEvent(before);
				expect(before.defaultPrevented).toBe(true);

				domSetParagraphText(view, 'ALPHA');
				editor.dispatchEvent(new Event('input', { bubbles: true }));
				dispatchComposition(editor, 'compositionend', 'ALPHA', true);
				await settle(80);

				expect(view.composing).toBe(false);
				expect(view.state.doc.textContent).not.toContain('ALPHA');
				expect(editor.textContent).not.toContain('ALPHA');
				expect(plain.value).toBe('Beta');
				if (workerHeld) {
					expect(editor.textContent).toBe('');
					expect(screen.getByRole('textbox', { name: 'Formatted message' })).toBe(editor);
				} else {
					expect(view.state.doc.textContent).toBe('Beta');
					expect(editor.textContent).toBe('Beta');
				}
			},
		);

		it('pastes at a DOM caret moved while the observer was paused after an interrupted composition', async () => {
			vi.mocked(parseComposerMarkdownInWorker).mockImplementation(async (request) =>
				parseComposerMarkdown(request),
			);
			const rendered = render(PromptComposerTestHost, {
				selectedChatId: 'chat-a',
				selectedStatus: 'running',
				initialDrafts: { 'chat-a': 'Alpha', 'chat-b': 'Beta' },
				onsubmit: vi.fn(),
			});
			const plain = document.querySelector<HTMLTextAreaElement>('[data-composer-plain-input]')!;
			await fireEvent.input(plain, { target: { value: 'Alpha' } });
			await selectMode('formatted');
			const editor = await screen.findByRole('textbox', { name: 'Formatted message' });
			await waitFor(() => expect(document.activeElement).toBe(editor));

			editor.focus();
			dispatchComposition(editor, 'compositionstart', '', true);
			await rendered.rerender({ selectedChatId: 'chat-b' });
			await waitFor(() => expect(editor.textContent).toBe('Beta'));
			await settle();

			editor.focus();
			const view = richEditor(editor).view;
			const posBeforeMove = view.state.selection.from;
			const textNode = editor.querySelector('p')?.firstChild as Text;
			expect(textNode?.nodeType).toBe(Node.TEXT_NODE);
			const targetOffset = posBeforeMove === 3 ? 4 : 2;
			const expectedPos = targetOffset + 1;
			expect(expectedPos).not.toBe(posBeforeMove);

			document.getSelection()?.setBaseAndExtent(textNode, targetOffset, textNode, targetOffset);
			document.dispatchEvent(new Event('selectionchange'));
			await settle(30);
			expect(view.state.selection.from).toBe(posBeforeMove);

			const transfer = new DataTransfer();
			transfer.setData('text/plain', 'X');
			await fireEvent.paste(editor, { clipboardData: transfer });
			await settle();

			const expectedText = 'Beta'.slice(0, targetOffset) + 'X' + 'Beta'.slice(targetOffset);
			expect(view.state.selection.from).toBe(expectedPos + 1);
			expect(view.state.doc.textContent).toBe(expectedText);
			expect(editor.textContent).toBe(expectedText);
			expect(plain.value).toBe(expectedText);
		});
	});
	describe('round 5 re-paused foreign composition regressions', () => {
		it.each([
			{ workerHeld: false, interrupt: 'pointerdown' },
			{ workerHeld: true, interrupt: 'pointerdown' },
			{ workerHeld: false, interrupt: 'shift' },
			{ workerHeld: true, interrupt: 'shift' },
		] as const)(
			're-pauses observer after intervening $interrupt and blocks ALPHA leak (workerHeld=$workerHeld)',
			async ({ workerHeld, interrupt }) => {
				vi.mocked(parseComposerMarkdownInWorker).mockImplementation(async (request) =>
					parseComposerMarkdown(request),
				);
				const rendered = render(PromptComposerTestHost, {
					selectedChatId: 'chat-a',
					selectedStatus: 'running',
					initialDrafts: { 'chat-a': 'Alpha', 'chat-b': 'Beta' },
					onsubmit: vi.fn(),
				});
				const plain = document.querySelector<HTMLTextAreaElement>('[data-composer-plain-input]')!;
				await fireEvent.input(plain, { target: { value: 'Alpha' } });
				await selectMode('formatted');
				const editor = await screen.findByRole('textbox', { name: 'Formatted message' });
				await waitFor(() => expect(document.activeElement).toBe(editor));

				const pending = Promise.withResolvers<ReturnType<typeof parseComposerMarkdown>>();
				vi.mocked(parseComposerMarkdownInWorker).mockImplementation((request) =>
					workerHeld && request.source === 'Beta'
						? pending.promise
						: Promise.resolve(parseComposerMarkdown(request)),
				);

				editor.focus();
				const startEvent = new CompositionEvent('compositionstart', { bubbles: true });
				editor.dispatchEvent(startEvent);
				const view = richEditor(editor).view;
				expect(view.composing).toBe(true);

				await rendered.rerender({ selectedChatId: 'chat-b' });
				await settle();
				if (!workerHeld) {
					await waitFor(() => expect(editor.textContent).toBe('Beta'));
					await settle();
				}

				if (interrupt === 'pointerdown') {
					editor.dispatchEvent(new MouseEvent('pointerdown', { bubbles: true, cancelable: true }));
				} else {
					editor.dispatchEvent(
						new KeyboardEvent('keydown', {
							key: 'Shift',
							keyCode: 16,
							bubbles: true,
							cancelable: true,
						}),
					);
				}

				const update = new CompositionEvent('compositionupdate', {
					bubbles: true,
					cancelable: true,
				});
				Object.defineProperty(update, 'data', { value: 'ALPHA' });
				editor.dispatchEvent(update);

				const InputEventCtor =
					typeof InputEvent === 'function' ? InputEvent : (Event as unknown as typeof InputEvent);
				const before = new InputEventCtor('beforeinput', { bubbles: true, cancelable: false });
				Object.defineProperty(before, 'inputType', { value: 'insertCompositionText' });
				Object.defineProperty(before, 'isComposing', { value: true });
				editor.dispatchEvent(before);
				expect(before.cancelable).toBe(false);

				domSetParagraphText(view, 'ALPHA');
				editor.dispatchEvent(new Event('input', { bubbles: true }));
				await settle(30);

				const end = new CompositionEvent('compositionend', { bubbles: true, cancelable: true });
				Object.defineProperty(end, 'data', { value: 'ALPHA' });
				editor.dispatchEvent(end);
				await settle(40);

				if (workerHeld) {
					await act(async () => {
						pending.resolve(parseComposerMarkdown({ source: 'Beta' }));
						await pending.promise;
					});
					await settle(80);
				}

				expect(view.composing).toBe(false);
				expect(view.state.doc.textContent).toBe('Beta');
				expect(editor.textContent).toBe('Beta');
				expect(plain.value).toBe('Beta');
			},
		);
	});
});

describe('WebKit deleteByComposition before compositionstart without chat switch', () => {

	it('allows deleteByComposition reconversion without pausing domObserver and commits kana cleanly', async () => {
		const { editor, textarea } = await formatted({ source: 'one kanji two' });
		const view = richEditor(editor).view;
		const paragraph = editor.querySelector('p')!;
		const textNode = paragraph.firstChild as Text;
		expect(textNode?.textContent).toBe('one kanji two');

		view.dispatch(view.state.tr.setSelection(TextSelection.create(view.state.doc, 5, 10)));
		document.getSelection()?.setBaseAndExtent(textNode, 4, textNode, 9);

		const domObserver = (view as unknown as { domObserver: { stop: () => void } }).domObserver;
		const stopSpy = vi.spyOn(domObserver, 'stop');

		const InputEventCtor =
			typeof InputEvent === 'function' ? InputEvent : (Event as unknown as typeof InputEvent);
		const before = new InputEventCtor('beforeinput', { bubbles: true, cancelable: true });
		Object.defineProperty(before, 'inputType', { value: 'deleteByComposition' });
		Object.defineProperty(before, 'isComposing', { value: true });
		editor.dispatchEvent(before);

		expect(before.defaultPrevented).toBe(false);
		expect(stopSpy).not.toHaveBeenCalled();
		stopSpy.mockRestore();

		editor.dispatchEvent(
			new CompositionEvent('compositionstart', { bubbles: true, cancelable: true }),
		);
		textNode.data = 'one kana two';
		document.getSelection()?.collapse(textNode, 8);
		const update = new CompositionEvent('compositionupdate', { bubbles: true, cancelable: true });
		Object.defineProperty(update, 'data', { value: 'kana' });
		editor.dispatchEvent(update);
		const end = new CompositionEvent('compositionend', { bubbles: true, cancelable: true });
		Object.defineProperty(end, 'data', { value: 'kana' });
		editor.dispatchEvent(end);
		await settle(100);

		expect(view.state.doc.textContent).toBe('one kana two');
		expect(editor.textContent).toBe('one kana two');
		expect(textarea.value).toBe('one kana two');
	});
});

function effectSessionRecord(id: string): ChatSessionRecord {
	return {
		id,
		parentChatId: null,
		lineage: null,
		projectPath: '/repo',
		orderGroup: 'normal',
		title: id,
		agentId: 'claude',
		model: 'sonnet',
		permissionMode: 'default',
		thinkingMode: 'none',
		agentSettings: { ownerId: 'claude', schemaVersion: 1, values: {} },
		createdAt: null,
		lastActivityAt: null,
		lastReadAt: null,
		isPinned: false,
		isArchived: false,
		isProcessing: false,
		processingPhase: null,
		isUnread: false,
		activityStatus: null,
		canReloadFromNativeHistory: false,
		status: 'running',
		agentOwnershipEpoch: 'epoch-1',
		tags: [],
		executorId: 'local',
	};
}

describe('formatted draft continuity across selectedChatId updates inside a running $effect', () => {
	async function mountEffectSwitchComposer(draftB: string) {
		vi.mocked(parseComposerMarkdownInWorker).mockImplementation(async (request) =>
			parseComposerMarkdown(request),
		);
		const sessions = new ChatSessionsStore();
		sessions.byId = {
			'chat-a': effectSessionRecord('chat-a'),
			'chat-b': effectSessionRecord('chat-b'),
		};
		sessions.order = ['chat-a', 'chat-b'];
		sessions.isLoadingChats = false;
		sessions.setSelectedChatId('chat-a');

		const chatDrafts = new ChatDraftStore();
		chatDrafts.setText('chat-a', 'Draft in chat A');
		chatDrafts.setText('chat-b', draftB);
		const composerState = new ComposerState(chatDrafts, {
			get activeChatId() {
				return sessions.selectedChatId;
			},
		});
		composerState.draftRestoreRequest = { chatId: 'chat-a', requestId: 0 };

		const layoutStore = createWorkspaceLayoutStore(
			reduceWorkspaceLayout(canonicalWorkspaceSnapshot(), [
				{ type: 'set-window-chat', windowId: 'window-main', chatId: 'chat-a' },
			]),
		);
		routeSyncOverride.current = {
			sessions,
			composerState,
			chatDrafts,
			workspace: {
				layout: layoutStore,
				currentWindowId: 'window-main',
				isMobile: false,
				composerAnchorSurfaceId: null,
			},
			workflows: { ownerReady: true },
			singletons: {},
		} satisfies RouteSyncStubState;

		const savedUrl = page.url;
		const savedParams = page.params;
		page.url = new URL('http://localhost/chat/chat-a');
		page.params = { id: 'chat-a' };

		let restoreSeq = 0;
		const chatNavigation = new AppShellChatNavigationController({
			get routeChatId() {
				return page.params.id as string | undefined;
			},
			get selectedChatId() {
				return sessions.selectedChatId;
			},
			isLoadingChats: false,
			get focusedChatId() {
				return sessions.selectedChatId;
			},
			hasChat: (id: string) => sessions.hasChat(id),
			showChatInCurrentWindow: async (id: string) => {
				sessions.setSelectedChatId(id);
			},
			setSelectedChatId: (id: string | null) => {
				sessions.setSelectedChatId(id);
				if (id !== null) {
					restoreSeq += 1;
					composerState.draftRestoreRequest = { chatId: id, requestId: restoreSeq };
				}
			},
			navigateToChat: async (id: string) => {
				page.params.id = id;
			},
			navigateToBareRoute: async () => {},
			requestComposerFocus: () => {},
			requestSidebarRecenter: () => {},
			reportOpenError: vi.fn(),
			reportDeleteError: () => {},
		});

		const rendered = render(PromptComposerTestHost, {
			selectedChatId: 'chat-a',
			selectedStatus: 'running',
			onsubmit: vi.fn(),
		});
		const routeHost = document.createElement('div');
		document.body.appendChild(routeHost);
		let mountedRoute: ReturnType<typeof mount> | null = null;

		try {
			const RouteSyncHost = (() => {
				setAppShell(new AppShellStore());
				setNotifications(createNotificationsStore());
				bindAppShellRoute(chatNavigation);
				return {};
			}) as unknown as Component;
			mountedRoute = mount(RouteSyncHost, { target: routeHost });
		} catch (error) {
			if (mountedRoute) await unmount(mountedRoute);
			routeHost.remove();
			page.url = savedUrl;
			page.params = savedParams;
			routeSyncOverride.current = null;
			throw error;
		}

		await selectMode('formatted');
		const editorEl = await screen.findByRole('textbox', { name: 'Formatted message' });
		await waitFor(() => expect(richEditor(editorEl).state.doc.textContent).toBe('Draft in chat A'));
		editorEl.focus();
		expect(document.activeElement).toBe(editorEl);
		const plain = document.querySelector<HTMLTextAreaElement>('[data-composer-plain-input]')!;
		expect(plain.value).toBe('Draft in chat A');

		const losses: string[] = [];
		editorEl.addEventListener('blur', () => losses.push('blur'));
		editorEl.addEventListener('focusout', () => losses.push('focusout'));

		return {
			editorEl,
			plain,
			losses,
			sessions,
			rerender: rendered.rerender,
			publishChat: (chatId: string) => {
				layoutStore.publish(
					layoutStore.revision,
					reduceWorkspaceLayout(layoutStore.snapshot, [
						{ type: 'set-window-chat', windowId: 'window-main', chatId },
					]),
				);
			},
			dispose: async () => {
				if (mountedRoute) await unmount(mountedRoute);
				routeHost.remove();
				page.url = savedUrl;
				page.params = savedParams;
				routeSyncOverride.current = null;
			},
		};
	}

	it.each([
		{ label: 'empty chat B draft', draftB: '' },
		{ label: 'non-empty chat B draft', draftB: 'Draft in chat B' },
	] as const)(
		'keeps exact ProseMirror node and focus with zero blur/focusout when switching to $label inside a running reactive effect',
		async ({ draftB }) => {
			const h = await mountEffectSwitchComposer(draftB);
			try {
				const editorEl = h.editorEl;

				h.publishChat('chat-b');
				await waitFor(() => expect(h.sessions.selectedChatId).toBe('chat-b'));
				await waitFor(() => expect(richEditor(editorEl).state.doc.textContent).toBe(draftB));
				expect(screen.getByRole('textbox', { name: 'Formatted message' })).toBe(editorEl);
				expect(h.plain.value).toBe(draftB);
				expect(document.activeElement).toBe(editorEl);

				h.publishChat('chat-a');
				await waitFor(() => expect(h.sessions.selectedChatId).toBe('chat-a'));
				await waitFor(() =>
					expect(richEditor(editorEl).state.doc.textContent).toBe('Draft in chat A'),
				);

				expect(editorEl.isConnected).toBe(true);
				expect(screen.getByRole('textbox', { name: 'Formatted message' })).toBe(editorEl);
				expect(h.plain.value).toBe('Draft in chat A');
				expect(document.activeElement).toBe(editorEl);
				expect(h.losses).toEqual([]);
			} finally {
				await h.dispose();
			}
		},
	);

	it('still switches cleanly to plain source textarea for a non-markdown literal chat (markdownInput false)', async () => {
		const h = await mountEffectSwitchComposer('Draft in chat B');
		try {
			await h.rerender({ executionPolicy: 'literal' });
			await waitFor(() =>
				expect(screen.queryByRole('textbox', { name: 'Formatted message' })).toBeNull(),
			);
			expect(h.editorEl.isConnected).toBe(false);
			expect(h.plain.closest('[hidden]')).toBeNull();
			expect(h.plain.value).toBe('Draft in chat A');

			h.publishChat('chat-b');
			await waitFor(() => expect(h.plain.value).toBe('Draft in chat B'));
			expect(h.plain.closest('[hidden]')).toBeNull();
			expect(screen.queryByRole('textbox', { name: 'Formatted message' })).toBeNull();
		} finally {
			await h.dispose();
		}
	});
});
