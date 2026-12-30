import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import PromptComposerTestHost from './PromptComposerTestHost.svelte';
import {
	emitLastPromptEditorTextChange,
	resetPromptEditorStub,
} from '$lib/components/prompt-editor/__tests__/PromptEditorStub.svelte';
import type { GitQuickSummaryReady } from '$lib/api/git.js';
import { ImageAttachmentState } from '$lib/chat/composer/image-attachment.svelte.js';
import { chatDraftStorageKey } from '$lib/utils/local-persistence.js';
import * as snippetsApi from '$lib/api/snippets';
import * as commandsApi from '$lib/api/commands.js';
import * as filesApi from '$lib/api/files.js';
import type { ProjectResolutionResponse, ProjectTarget } from '$shared/project-resolution';
import { ModelCatalogStore, type AgentMetadata } from '$lib/agents/model-catalog-store.svelte';
import { localExecutor, remoteExecutor } from '$lib/executors/__tests__/fixtures';
import type { ComposerAvailabilityNoticePresentation } from '$lib/chat/composer/composer-availability.js';
import { NATIVE_KEYBOARD_EVENT } from '$lib/native/native-keyboard.js';

function conversationalCatalog(): ModelCatalogStore {
	const catalog = new ModelCatalogStore();
	catalog.forExecutor(remoteExecutor.id).agentMetadata.claude = {
		selectionLabel: 'Model', inputFormatByModel: {},
		id: 'claude', label: 'Claude', executionPolicy: 'conversation', defaultModel: 'opus',
		supportsCompact: false, supportsFork: false, supportsForkAtMessage: false,
		supportsForkWhileRunning: false, supportsUpdateProjectPath: true,
		supportsSteering: false, supportsSingleQuery: true, supportsImages: false, fileAttachmentMimeTypes: [],
		acceptsApiProviderEndpoints: false, supportedProtocols: [], authLoginSupported: false,
		supportedPermissionModes: [], supportedThinkingModes: [], settings: [],
		defaultSettings: { ownerId: 'claude', schemaVersion: 1, values: {} },
	} satisfies AgentMetadata;
	return catalog;
}

vi.mock('$lib/api/snippets', async (importOriginal) => {
	const actual = await importOriginal<typeof import('$lib/api/snippets')>();
	return { ...actual, expandSnippet: vi.fn() };
});

vi.mock('$lib/components/prompt-editor/PromptEditor.svelte', async () => ({
	default: (await import('$lib/components/prompt-editor/__tests__/PromptEditorStub.svelte'))
		.default,
}));

function nextAnimationFrame(): Promise<void> {
	return new Promise((resolve) => {
		requestAnimationFrame(() => resolve());
	});
}

async function expectComposerFocus(textarea: HTMLElement): Promise<void> {
	await nextAnimationFrame();
	await waitFor(() => {
		expect(document.activeElement).toBe(textarea);
	});
}

async function inputAtCaret(
	textarea: HTMLTextAreaElement,
	value: string,
	caret: number,
	eventInit: InputEventInit = {},
): Promise<void> {
	textarea.value = value;
	textarea.setSelectionRange(caret, caret);
	await fireEvent.input(textarea, eventInit);
}

function mockNativeKeyboard() {
	const setSteerShortcutActive = vi.fn();
	window.__GARCON_NATIVE__ = {
		version: 1,
		requestServerChooser() {},
		keyboard: { setSteerShortcutActive },
	};
	return setSteerShortcutActive;
}

function dispatchNativeSteer(): void {
	window.dispatchEvent(new CustomEvent(NATIVE_KEYBOARD_EVENT, {
		detail: { action: 'steer-or-submit' },
	}));
}

function quickSummary(overrides: Partial<GitQuickSummaryReady> = {}): GitQuickSummaryReady {
	return {
		status: 'ready',
		project: '/workspace/project',
		branch: 'main',
		hasChanges: true,
		hasUntracked: false,
		diffStats: { additions: 1, deletions: 0 },
		...overrides,
	};
}

describe('PromptComposer focus', () => {
	it.each(['in', 'rename', 'move', 'tag', 'fork'])(
		'completes the literal /%s app command without provider discovery or submission', async name => {
			const onsubmit = vi.fn();
			const discover = vi.spyOn(commandsApi, 'getSlashCommands');
			try {
				render(PromptComposerTestHost, {
					selectedChatId: 'synthetic-literal-command', selectedStatus: 'running',
					executionPolicy: 'literal', onsubmit,
				});
				const input = screen.getByRole<HTMLTextAreaElement>('textbox');
				await inputAtCaret(input, `/${name}`, name.length + 1);
				await screen.findByText(`/${name}`);
				await fireEvent.keyDown(input, { key: 'Tab' });
				expect(input.value).toBe(`/${name} `);
				expect(onsubmit).not.toHaveBeenCalled();
				expect(discover).not.toHaveBeenCalled();
			} finally { discover.mockRestore(); }
		},
	);
	it.each(['/usr/bin/printf', '/md', '/markdown', '/compact', '/snippet', '/In', ' /in'])(
		'keeps a literal completion menu out of ordinary source: %s', async source => {
			render(PromptComposerTestHost, { selectedChatId: 'synthetic-literal-source', executionPolicy: 'literal' });
			const input = screen.getByRole<HTMLTextAreaElement>('textbox');
			await inputAtCaret(input, source, source.length);
			expect(screen.queryByRole('listbox')).toBeNull();
			expect(input.value).toBe(source);
		},
	);
	it.each(['literal', 'conversation'] as const)('labels Clear as Send rather than Queue for %s agents', async executionPolicy => {
		render(PromptComposerTestHost, {
			selectedChatId: 'synthetic-clear-label', selectedStatus: 'running',
			executionPolicy, requiresQueuedSubmission: true,
		});
		const input = screen.getByRole<HTMLTextAreaElement>('textbox');
		await fireEvent.input(input, { target: { value: '/clear' } });
		expect(screen.queryByRole('button', { name: 'Queue message' })).toBeNull();
		expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Send message' }).disabled).toBe(false);
	});
	it('keeps Send disabled while the selected chat is absent from the replaced catalog', async () => {
		const onsubmit = vi.fn();
		const { rerender } = render(PromptComposerTestHost, { onsubmit });
		const input = screen.getByRole<HTMLTextAreaElement>('textbox');
		const send = () => screen.getByRole<HTMLButtonElement>('button', { name: 'Send message' });
		await inputAtCaret(input, 'Draft kept across reconnect', 26);
		await expectComposerFocus(input);
		expect(send().disabled).toBe(false);

		await rerender({ onsubmit, currentSelectionMissing: true });
		expect(send().disabled).toBe(true);
		expect(input.disabled).toBe(false);
		expect(document.activeElement).toBe(input);
		await fireEvent.keyDown(input, { key: 'Enter' });
		await fireEvent.submit(input.closest('form') as HTMLFormElement);
		expect(onsubmit).not.toHaveBeenCalled();
		expect(input.value).toBe('Draft kept across reconnect');
		await inputAtCaret(input, 'Draft kept across reconnect!', 27);
		await expectComposerFocus(input);

		await rerender({ onsubmit, currentSelectionMissing: false });
		await waitFor(() => expect(send().disabled).toBe(false));
		await fireEvent.keyDown(input, { key: 'Enter' });
		expect(onsubmit).toHaveBeenCalledOnce();
	});
	it('disables settings controls while the selected chat is absent from the replaced catalog', async () => {
		const { rerender } = render(PromptComposerTestHost);
		const permission = () =>
			screen.getByRole<HTMLButtonElement>('button', { name: 'Permission mode: Default' });
		const effort = () =>
			screen.getByRole<HTMLButtonElement>('button', { name: 'Thinking effort: Default' });
		const model = () =>
			document.querySelector<HTMLButtonElement>('[data-slot="model-selector-trigger"]');
		const input = screen.getByRole<HTMLTextAreaElement>('textbox');
		await inputAtCaret(input, 'Draft kept across reconnect', 26);
		await expectComposerFocus(input);
		expect(permission().disabled).toBe(false);
		expect(effort().disabled).toBe(false);
		expect(model()?.disabled).toBe(false);

		await rerender({ currentSelectionMissing: true });
		expect(permission().disabled).toBe(true);
		expect(effort().disabled).toBe(true);
		expect(model()?.disabled).toBe(true);
		expect(input.disabled).toBe(false);
		expect(document.activeElement).toBe(input);
		await inputAtCaret(input, 'Draft kept across reconnect!', 27);
		await expectComposerFocus(input);

		await rerender({ currentSelectionMissing: false });
		expect(permission().disabled).toBe(false);
		expect(effort().disabled).toBe(false);
		expect(model()?.disabled).toBe(false);
	});
	it.each([
		{ control: 'Permission mode: Default', choice: /Bypass Permissions/ },
		{ control: 'Thinking effort: Default', choice: /^High/ },
	])(
		'locks an open $control menu while the selected chat is absent from the replaced catalog',
		async ({ control, choice: choiceName }) => {
			const onChange = vi.fn();
			const callbacks = { onPermissionModeChange: onChange, onThinkingModeChange: onChange };
			const { rerender } = render(PromptComposerTestHost, callbacks);
			await fireEvent.click(screen.getByRole('button', { name: control }));
			const choice = await screen.findByRole('menuitemradio', { name: choiceName });

			await rerender({ ...callbacks, currentSelectionMissing: true });
			expect(choice.getAttribute('aria-disabled')).toBe('true');
			await fireEvent.click(choice);
			expect(onChange).not.toHaveBeenCalled();
			expect(screen.getByRole('button', { name: control })).toHaveProperty('disabled', true);

			await rerender({ ...callbacks, currentSelectionMissing: false });
			await fireEvent.click(choice);
			expect(onChange).toHaveBeenCalledOnce();
			expect(screen.queryByRole('button', { name: control })).toBeNull();
		},
	);
	it.each(['Tab', 'Enter'])('completes literal /clear with %s without submitting', async (key) => {
		const onsubmit = vi.fn();
		render(PromptComposerTestHost, {
			selectedChatId: 'synthetic-literal-clear', selectedStatus: 'running',
			executionPolicy: 'literal', onsubmit,
		});
		const input = screen.getByRole<HTMLTextAreaElement>('textbox');
		await inputAtCaret(input, '/cl', 3);
		await waitFor(() => expect(screen.getAllByRole('option')).toHaveLength(1));
		await fireEvent.keyDown(input, { key: 'ArrowDown' });
		await fireEvent.keyDown(input, { key });
		expect(input.value).toBe('/clear ');
		expect(onsubmit).not.toHaveBeenCalled();
		expect(screen.queryByRole('listbox')).toBeNull();
		await fireEvent.keyDown(input, { key: 'Enter' });
		expect(onsubmit).toHaveBeenCalledOnce();
	});
	it('offers Clear for the literal chat while a different agent is displayed', async () => {
		const catalog = conversationalCatalog();
		const target = catalog.forExecutor(remoteExecutor.id);
		const metadata = target.agentMetadata.claude;
		target.agentMetadata = {
			claude: { ...metadata, executionPolicy: 'literal' },
			codex: { ...metadata, id: 'codex' },
		};
		vi.spyOn(target, 'refreshIfStale').mockResolvedValue();
		render(PromptComposerTestHost, {
			selectedExecutorId: remoteExecutor.id, executors: [localExecutor, remoteExecutor],
			executionAgentId: 'codex', catalog,
		});
		const input = screen.getByRole<HTMLTextAreaElement>('textbox');
		await inputAtCaret(input, '/cl', 3);
		await waitFor(() => expect(screen.getByText('/clear')).toBeTruthy());
		await inputAtCaret(input, '/compact', 8);
		expect(screen.queryByText('/compact')).toBeNull();
	});

	it('refreshes the current remote chat catalog independently of the displayed destination', async () => {
		const catalog = conversationalCatalog();
		const current = catalog.forExecutor(remoteExecutor.id);
		const refreshCurrent = vi.spyOn(current, 'refreshIfStale').mockResolvedValue();
		const refreshTarget = vi.spyOn(catalog, 'refreshIfStale').mockResolvedValue();
		render(PromptComposerTestHost, {
			selectedExecutorId: remoteExecutor.id, executionExecutorId: 'local',
			executors: [localExecutor, remoteExecutor], catalog,
		});
		await waitFor(() => expect(refreshTarget).toHaveBeenCalled());
		refreshCurrent.mockClear();
		current.invalidate();
		await waitFor(() => expect(refreshCurrent).toHaveBeenCalled());
	});

	it('holds commands when only the destination catalog is loaded', async () => {
		const catalog = conversationalCatalog();
		catalog.forExecutor(remoteExecutor.id).lastValidatedAt = Date.now();
		vi.spyOn(catalog, 'refreshIfStale').mockResolvedValue();
		vi.spyOn(catalog.forExecutor(remoteExecutor.id), 'refreshIfStale').mockResolvedValue();
		const onsubmit = vi.fn();
		const onSteerPreferredSubmit = vi.fn();
		render(PromptComposerTestHost, {
			selectedExecutorId: 'local', executionExecutorId: remoteExecutor.id,
			executors: [localExecutor, remoteExecutor], catalog, onsubmit, onSteerPreferredSubmit,
		});
		const input = screen.getByRole('textbox');
		for (const text of ['/fork', '/compact', '/handoff next', '/steer next', '/in 5m   echo hi  ', '/tag add test']) {
			await fireEvent.input(input, { target: { value: text } });
			expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Send message' }).disabled).toBe(true);
			await fireEvent.keyDown(input, { key: 'Enter' });
			await fireEvent.keyDown(input, { key: 'Enter', ctrlKey: true });
		}
		expect(onsubmit).not.toHaveBeenCalled();
		expect(onSteerPreferredSubmit).not.toHaveBeenCalled();
		await fireEvent.input(input, { target: { value: 'Ordinary input' } });
		await fireEvent.keyDown(input, { key: 'Enter' });
		expect(onsubmit).toHaveBeenCalledOnce();
	});

	it('keeps controller commands available when the displayed agent catalog entry is missing', async () => {
		const catalog = conversationalCatalog();
		vi.spyOn(catalog.forExecutor(remoteExecutor.id), 'refreshIfStale').mockResolvedValue();
		const onsubmit = vi.fn();
		render(PromptComposerTestHost, {
			selectedExecutorId: remoteExecutor.id, executors: [localExecutor, remoteExecutor],
			executionAgentId: 'codex', catalog, onsubmit,
		});
		const input = screen.getByRole('textbox');
		await fireEvent.input(input, { target: { value: '/rename Synthetic title' } });
		await fireEvent.keyDown(input, { key: 'Enter' });
		expect(onsubmit).toHaveBeenCalledOnce();
		catalog.forExecutor(remoteExecutor.id).lastValidatedAt = Date.now();
		await fireEvent.input(input, { target: { value: '/compact' } });
		await fireEvent.keyDown(input, { key: 'Enter' });
		expect(onsubmit).toHaveBeenCalledTimes(2);
	});

	it('hides Clear autocomplete for conversational chats', async () => {
		const commands = vi.spyOn(commandsApi, 'getSlashCommands').mockResolvedValue([
			{ name: 'clear', source: 'command', description: 'Synthetic native command' },
		]);
		try {
			render(PromptComposerTestHost, {
				selectedChatId: 'synthetic-conversation-clear', selectedStatus: 'running',
				executionPolicy: 'conversation',
			});
			const input = screen.getByRole<HTMLTextAreaElement>('textbox');
			await inputAtCaret(input, '/cl', 3);
			await waitFor(() => expect(screen.getByText('No matching commands')).toBeTruthy());
			expect(screen.queryByText('/clear')).toBeNull();
		} finally {
			commands.mockRestore();
		}
	});

	it.each(['@', '/'])('does not let a hidden %s completion menu intercept Escape', async (trigger) => {
		const commands = vi.spyOn(commandsApi, 'getSlashCommands').mockResolvedValue([]);
		const files = vi.spyOn(filesApi, 'getFileList').mockResolvedValue([]);
		try {
			const props = { selectedChatId: 'synthetic-hidden-completion' };
			const { component, rerender } = render(PromptComposerTestHost, props);
			const input = screen.getByRole<HTMLTextAreaElement>('textbox');
			await inputAtCaret(input, trigger, trigger.length);
			await screen.findByRole('listbox');

			await rerender({ ...props, isVisible: false });

			expect(screen.queryByRole('listbox')).toBeNull();
			const escape = new KeyboardEvent('keydown', { key: 'Escape', cancelable: true });
			expect(component.getFocusServices().transientLayers.handleEscape(escape)).toBe(false);
		} finally {
			commands.mockRestore();
			files.mockRestore();
		}
	});
	it('checks Send against the draft startup executor even when the displayed executor is ready', async () => {
		const onsubmit = vi.fn();
		const { rerender } = render(PromptComposerTestHost, {
			selectedStatus: 'draft',
			executors: [localExecutor, { ...remoteExecutor, availability: 'offline' }],
			startup: {
				executorId: remoteExecutor.id, agentId: 'claude', model: 'opus',
				permissionMode: 'default', thinkingMode: 'none', firstMessage: '',
				agentSettings: { ownerId: 'claude', schemaVersion: 1, values: {} },
			},
			onsubmit,
		});
		const input = screen.getByRole('textbox');
		await fireEvent.input(input, { target: { value: 'start' } });
		expect(screen.getByText('Worker is unavailable.')).toBeTruthy();
		const send = screen.getByRole<HTMLButtonElement>('button', { name: 'Send message' });
		expect(send.disabled).toBe(true);
		await fireEvent.click(send);
		await fireEvent.keyDown(input, { key: 'Enter' });
		expect(onsubmit).not.toHaveBeenCalled();
		await rerender({ startup: undefined });
		expect(send.disabled).toBe(false);
		await fireEvent.click(send);
		expect(onsubmit).toHaveBeenCalledOnce();
	});

	it.each(['', 'printf command'])('preserves incompatible draft attachments and blocks all submit paths: %s', async (source) => {
		const onsubmit = vi.fn();
		const { container, rerender } = render(PromptComposerTestHost, {
			selectedChatId: 'synthetic-draft', selectedStatus: 'draft', onsubmit,
		});
		const input = screen.getByRole<HTMLTextAreaElement>('textbox');
		await fireEvent.input(input, { target: { value: source } });
		await fireEvent.change(container.querySelector('input[type="file"]')!, {
			target: { files: [new File(['notes'], 'notes.pdf', { type: 'application/pdf' })] },
		});
		expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Send message' }).disabled).toBe(false);
		await rerender({ executionPolicy: 'literal', fileAttachmentMimeTypes: [] });
		expect(screen.getByRole('alert').textContent).toContain('Remove attachments');
		const send = screen.getByRole<HTMLButtonElement>('button', { name: 'Send message' });
		expect(send.disabled).toBe(true);
		await fireEvent.click(send);
		await fireEvent.keyDown(input, { key: 'Enter' });
		await fireEvent.keyDown(input, { key: 'Enter', ctrlKey: true });
		expect(onsubmit).not.toHaveBeenCalled();
		expect(screen.getByTestId('composer-attachment-count').textContent).toBe('1');
		await fireEvent.click(screen.getByRole('button', { name: 'Remove attachment notes.pdf' }));
		expect(send.disabled).toBe(!source);
		expect(screen.queryByRole('alert')).toBeNull();
	});
	it('recalls only into an empty draft, browses with arrows, and releases recall after editing or switching chats', async () => {
		const rendered = render(PromptComposerTestHost, {
			recallPrompts: [
				{ ordinal: 3, content: 'Synthetic latest prompt' },
				{ ordinal: 1, content: 'Synthetic earlier prompt' },
			],
		});
		const textarea = screen.getByRole<HTMLTextAreaElement>('textbox');
		await fireEvent.keyDown(textarea, { key: 'ArrowUp', isComposing: true });
		expect(textarea.value).toBe('');
		await fireEvent.keyDown(textarea, { key: 'ArrowUp', shiftKey: true });
		expect(textarea.value).toBe('');
		await fireEvent.keyDown(textarea, { key: 'ArrowUp' });
		expect(textarea.value).toBe('Synthetic latest prompt');
		await fireEvent.keyDown(textarea, { key: 'ArrowUp' });
		expect(textarea.value).toBe('Synthetic earlier prompt');
		await fireEvent.keyDown(textarea, { key: 'ArrowDown' });
		expect(textarea.value).toBe('Synthetic latest prompt');
		await fireEvent.keyDown(textarea, { key: 'ArrowDown' });
		expect(textarea.value).toBe('');
		await fireEvent.keyDown(textarea, { key: 'ArrowUp' });
		await fireEvent.input(textarea, { target: { value: 'Synthetic edited draft' } });
		await fireEvent.keyDown(textarea, { key: 'ArrowUp' });
		expect(textarea.value).toBe('Synthetic edited draft');
		await fireEvent.input(textarea, { target: { value: '' } });
		await rendered.rerender({
			selectedChatId: 'chat-2',
			recallPrompts: [{ ordinal: 1, content: 'Synthetic second chat prompt' }],
		});
		await fireEvent.keyDown(textarea, { key: 'ArrowUp' });
		expect(textarea.value).toBe('Synthetic second chat prompt');
	});
	afterEach(() => {
		cleanup();
		resetPromptEditorStub();
		vi.mocked(snippetsApi.expandSnippet).mockReset();
		document.querySelector('[data-testid="outside-focus"]')?.remove();
		delete window.__GARCON_NATIVE__;
		localStorage.removeItem('composerHeight');
	});

	it('hides the composer executor selector when only Local is configured', () => {
		render(PromptComposerTestHost, { executors: [localExecutor] });

		expect(screen.queryByRole('button', { name: /Executor:/ })).toBeNull();
	});

	it.each([
		remoteExecutor,
		{ ...remoteExecutor, availability: 'offline' as const },
		{ ...remoteExecutor, enabled: false },
	])(
		'shows the composer executor selector with a configured remote (availability=$availability, enabled=$enabled)',
		(executor) => {
			render(PromptComposerTestHost, {
				executors: [localExecutor, executor],
			});

			expect(screen.getByRole('button', { name: 'Executor: Local' })).toBeTruthy();
		},
	);

	it('keeps a removed remote identifiable without falling back to Local', () => {
		render(PromptComposerTestHost, {
			executors: [localExecutor],
			selectedExecutorId: remoteExecutor.id,
		});

		expect(screen.getByRole('button', { name: `Executor: Unavailable executor: ${remoteExecutor.id}` })).toBeTruthy();
	});

	it('updates executor visibility without remounting or clearing the composer draft', async () => {
		const { component, rerender } = render(PromptComposerTestHost, {
			executors: [localExecutor],
		});
		const textarea = screen.getByRole<HTMLTextAreaElement>('textbox');
		await fireEvent.input(textarea, { target: { value: 'Synthetic preserved draft' } });
		textarea.focus();

		component.applyExecutors([localExecutor, remoteExecutor]);
		await screen.findByRole('button', { name: 'Executor: Local' });
		component.applyExecutors([localExecutor]);
		await waitFor(() => expect(screen.queryByRole('button', { name: /Executor:/ })).toBeNull());
		expect(screen.getByRole('textbox')).toBe(textarea);
		expect(textarea.value).toBe('Synthetic preserved draft');
		expect(document.activeElement).toBe(textarea);

		await rerender({ selectedChatId: 'remote-chat', selectedExecutorId: remoteExecutor.id });
		expect(screen.getByRole('button', { name: /Executor: Unavailable executor/ })).toBeTruthy();
		await rerender({ selectedChatId: 'chat-1', selectedExecutorId: 'local' });
		await waitFor(() => expect(screen.queryByRole('button', { name: /Executor:/ })).toBeNull());
		expect(screen.getByRole('textbox')).toBe(textarea);
		expect(textarea.value).toBe('Synthetic preserved draft');
		await expectComposerFocus(textarea);
	});

	it('keeps only the delayed Send spinner while a draft catalog loads', async () => {
		vi.useFakeTimers();
		try {
			const catalog = conversationalCatalog();
			catalog.lastValidatedAt = Date.now();
			const remote = catalog.forExecutor(remoteExecutor.id);
			remote.invalidate();
			remote.isRefreshing = true;
			vi.spyOn(catalog, 'refreshIfStale').mockResolvedValue();
			const refresh = vi.spyOn(remote, 'refreshIfStale').mockResolvedValue();
			render(PromptComposerTestHost, {
				selectedStatus: 'draft', catalog, executors: [localExecutor, remoteExecutor],
				startup: {
					executorId: remoteExecutor.id, agentId: 'claude', model: 'opus',
					permissionMode: 'default', thinkingMode: 'none', firstMessage: '',
					agentSettings: { ownerId: 'claude', schemaVersion: 1, values: {} },
				},
			});
			const send = screen.getByRole('button', { name: 'Loading models...' });
			await vi.advanceTimersByTimeAsync(349);
			expect(refresh).toHaveBeenCalled();
			expect(send.querySelector('.animate-spin')).toBeNull();
			await vi.advanceTimersByTimeAsync(1);
			expect(send.querySelector('.animate-spin')).toBeTruthy();
			expect(send.getAttribute('aria-busy')).toBe('true');
			await vi.advanceTimersByTimeAsync(4_000);
			expect(screen.queryByText('Loading models...')).toBeNull();
			expect(screen.queryByRole('button', { name: 'Retry' })).toBeNull();
			expect(send.querySelector('.animate-spin')).toBeTruthy();
			remote.lastValidatedAt = Date.now();
			await vi.advanceTimersByTimeAsync(0);
			expect(screen.queryByText('Loading models...')).toBeNull();
			expect(send.hasAttribute('aria-busy')).toBe(false);
		} finally {
			vi.useRealTimers();
		}
	});

	it.each(['request-failed', 'missing'])('retries both catalog and project after %s', async failure => {
		const catalog = conversationalCatalog();
		const remote = catalog.forExecutor(remoteExecutor.id);
		remote.invalidate();
		remote.error = 'Catalog failed';
		vi.spyOn(catalog, 'refreshIfStale').mockResolvedValue();
		vi.spyOn(remote, 'refreshIfStale').mockResolvedValue();
		const retry = vi.spyOn(remote, 'forceRefresh').mockResolvedValue();
		const fetchProjectResolution = vi.fn(async (target: ProjectTarget): Promise<ProjectResolutionResponse> => {
			if (failure === 'request-failed') throw new Error('Project failed');
			return { target, resolution: { kind: 'unavailable', reason: 'not-found' } };
		});
		render(PromptComposerTestHost, {
			selectedStatus: 'draft',
			selectedExecutorId: remoteExecutor.id, executors: [localExecutor, remoteExecutor],
			catalog, fetchProjectResolution,
		});
		await fireEvent.input(screen.getByRole('textbox'), { target: { value: '/' } });
		await waitFor(() => expect(fetchProjectResolution).toHaveBeenCalledOnce());
		await screen.findByText(failure === 'missing' ? 'Project folder unavailable' : 'Catalog failed');
		fetchProjectResolution.mockReturnValue(new Promise(() => {}));
		retry.mockReturnValue(new Promise(() => {}));
		vi.useFakeTimers();
		try {
			const button = screen.getByRole('button', { name: 'Retry' });
			await fireEvent.click(button);
			expect(retry).toHaveBeenCalledOnce();
			expect(fetchProjectResolution).toHaveBeenCalledTimes(2);
			await vi.advanceTimersByTimeAsync(2_000);
			await fireEvent.click(button);
			expect(retry).toHaveBeenCalledTimes(2);
			expect(fetchProjectResolution).toHaveBeenCalledTimes(3);
		} finally {
			vi.useRealTimers();
		}
	});

	it('submits a hydrated native existing chat through click and Enter during initial and reconnect catalog loads', async () => {
		const catalog = conversationalCatalog();
		const remote = catalog.forExecutor(remoteExecutor.id);
		remote.invalidate();
		const coldLoad = Promise.withResolvers<void>();
		const reconnectLoad = Promise.withResolvers<void>();
		const load = vi
			.fn()
			.mockReturnValueOnce(coldLoad.promise)
			.mockReturnValueOnce(reconnectLoad.promise);
		vi.spyOn(remote, 'refreshIfStale').mockImplementation(async () => {
			if (!remote.isValidated) {
				await load();
				remote.lastValidatedAt = Date.now();
			}
		});
		vi.spyOn(catalog, 'refreshIfStale').mockResolvedValue();
		const onsubmit = vi.fn();
		const onSteerPreferredSubmit = vi.fn();
		render(PromptComposerTestHost, {
			selectedExecutorId: remoteExecutor.id,
			executors: [localExecutor, remoteExecutor],
			catalog,
			onsubmit,
			onSteerPreferredSubmit,
		});
		const textarea = screen.getByRole('textbox');
		await fireEvent.input(textarea, { target: { value: 'Synthetic remote input' } });
		const send = screen.getByRole<HTMLButtonElement>('button', { name: 'Send message' });
		await waitFor(() => expect(load).toHaveBeenCalledTimes(1));
		expect(send.disabled).toBe(false);
		expect(screen.queryByRole('button', { name: 'Loading models...' })).toBeNull();
		await fireEvent.click(send);
		await fireEvent.keyDown(textarea, { key: 'Enter' });
		expect(onsubmit).toHaveBeenCalledTimes(2);
		coldLoad.resolve();
		await waitFor(() => expect(remote.isValidated).toBe(true));
		expect(send.disabled).toBe(false);

		remote.invalidate();
		expect(remote.isValidated).toBe(false);
		await waitFor(() => expect(load).toHaveBeenCalledTimes(2));
		expect(send.disabled).toBe(false);
		await fireEvent.keyDown(textarea, { key: 'Enter', ctrlKey: true });
		await fireEvent.click(send);
		expect(onSteerPreferredSubmit).toHaveBeenCalledOnce();
		expect(onsubmit).toHaveBeenCalledTimes(3);
		reconnectLoad.resolve();
		await waitFor(() => expect(remote.isValidated).toBe(true));
		expect(send.disabled).toBe(false);
	});

	it('gates a pending handoff back to the durable owner through click, Enter, and steer', async () => {
		const catalog = conversationalCatalog();
		const remote = catalog.forExecutor(remoteExecutor.id);
		remote.invalidate();
		vi.spyOn(catalog, 'refreshIfStale').mockResolvedValue();
		vi.spyOn(remote, 'refreshIfStale').mockResolvedValue();
		const onsubmit = vi.fn();
		const onSteerPreferredSubmit = vi.fn();
		render(PromptComposerTestHost, {
			selectedExecutorId: remoteExecutor.id,
			selectedIsProcessing: true,
			hasPendingHandoff: true,
			executors: [localExecutor, remoteExecutor],
			catalog,
			onsubmit,
			onSteerPreferredSubmit,
		});
		const textarea = screen.getByRole('textbox');
		await fireEvent.input(textarea, { target: { value: 'Synthetic return to durable owner' } });
		const send = screen.getByRole<HTMLButtonElement>('button', { name: 'Loading models...' });
		expect(send.disabled).toBe(true);
		await fireEvent.click(send);
		await fireEvent.keyDown(textarea, { key: 'Enter' });
		await fireEvent.keyDown(textarea, { key: 'Enter', ctrlKey: true });
		expect(onsubmit).not.toHaveBeenCalled();
		expect(onSteerPreferredSubmit).not.toHaveBeenCalled();
	});

	it.each((['conversation', 'literal'] as const).flatMap(executionPolicy =>
		['offline', 'cold-catalog'].map(availability => ({ availability, executionPolicy }))))(
		'allows $executionPolicy controller commands through click, Enter and steer shortcut with $availability',
		async ({ availability, executionPolicy }) => {
			const catalog = conversationalCatalog();
			const remote = catalog.forExecutor(remoteExecutor.id);
			remote.agentMetadata.claude = { ...remote.agentMetadata.claude, executionPolicy };
			remote.invalidate();
			vi.spyOn(catalog, 'refreshIfStale').mockResolvedValue();
			vi.spyOn(remote, 'refreshIfStale').mockResolvedValue();
			const onsubmit = vi.fn();
			const onSteerPreferredSubmit = vi.fn();
			render(PromptComposerTestHost, {
				selectedExecutorId: remoteExecutor.id,
				executionPolicy,
				executors: [
					localExecutor,
					{
						...remoteExecutor,
						availability: availability === 'offline' ? 'offline' : 'ready',
					},
				],
				catalog,
				onsubmit,
				onSteerPreferredSubmit,
			});
			const textarea = screen.getByRole('textbox');
			for (const text of [
				'/rename Synthetic title',
				'/move top',
				'/tag add urgent',
				'/in 1h Synthetic follow-up',
			]) {
				onsubmit.mockClear();
				onSteerPreferredSubmit.mockClear();
				await fireEvent.input(textarea, { target: { value: text } });
				const send = screen.getByRole<HTMLButtonElement>('button', { name: 'Send message' });
				expect(send.disabled).toBe(false);
				await fireEvent.click(send);
				await fireEvent.keyDown(textarea, { key: 'Enter' });
				await fireEvent.keyDown(textarea, { key: 'Enter', ctrlKey: true });
				expect(onsubmit).toHaveBeenCalledTimes(2);
				expect(onSteerPreferredSubmit).toHaveBeenCalledOnce();
			}
			onsubmit.mockClear();
			onSteerPreferredSubmit.mockClear();
			await fireEvent.input(textarea, { target: { value: '/compact' } });
			await fireEvent.keyDown(textarea, { key: 'Enter' });
			await fireEvent.keyDown(textarea, { key: 'Enter', ctrlKey: true });
			expect(onsubmit).not.toHaveBeenCalled();
			expect(onSteerPreferredSubmit).not.toHaveBeenCalled();
		},
	);

	it('keeps offline draft commands gated across click, Enter and the steer shortcut', async () => {
		const onsubmit = vi.fn();
		const onSteerPreferredSubmit = vi.fn();
		render(PromptComposerTestHost, {
			selectedStatus: 'draft',
			selectedExecutorId: remoteExecutor.id,
			executors: [localExecutor, { ...remoteExecutor, availability: 'offline' }],
			onsubmit,
			onSteerPreferredSubmit,
		});
		const textarea = screen.getByRole('textbox');
		for (const text of [
			'/rename Synthetic title',
			'/move top',
			'/tag add urgent',
			'/in 1h Synthetic follow-up',
		]) {
			await fireEvent.input(textarea, { target: { value: text } });
			const send = screen.getByRole<HTMLButtonElement>('button', { name: 'Send message' });
			expect(send.disabled).toBe(true);
			await fireEvent.click(send);
			await fireEvent.keyDown(textarea, { key: 'Enter' });
			await fireEvent.keyDown(textarea, { key: 'Enter', ctrlKey: true });
		}
		expect(onsubmit).not.toHaveBeenCalled();
		expect(onSteerPreferredSubmit).not.toHaveBeenCalled();
	});

	it('keeps remote draft submission blocked after catalog failure and offers an explicit retry', async () => {
		const catalog = conversationalCatalog();
		const remote = catalog.forExecutor(remoteExecutor.id);
		remote.invalidate();
		vi.spyOn(catalog, 'refreshIfStale').mockResolvedValue();
		vi.spyOn(remote, 'refreshIfStale').mockImplementation(async () => {
			if (remote.lastValidatedAt === null) remote.error = 'Catalog unavailable';
		});
		const retry = vi.spyOn(remote, 'forceRefresh').mockImplementation(async () => {
			remote.error = null;
			remote.lastValidatedAt = Date.now();
		});
		const onsubmit = vi.fn();
		const onAvailabilityNoticeChange = vi.fn();
		const { container } = render(PromptComposerTestHost, {
			selectedStatus: 'draft',
			selectedExecutorId: remoteExecutor.id,
			executors: [localExecutor, remoteExecutor],
			catalog,
			onsubmit,
			onAvailabilityNoticeChange,
		});
		const textarea = screen.getByRole('textbox');
		const surface = container.querySelector<HTMLElement>('[data-composer]')!;
		const surfaceMarkup = surface.className;
		await fireEvent.input(textarea, { target: { value: 'Synthetic retry input' } });
		await screen.findByText('Catalog unavailable');
		const notice = container.querySelector('[data-composer-availability-notice="catalog-failed"]');
		expect(notice?.textContent).toContain('Failed to load model catalog');
		expect(notice?.contains(surface)).toBe(false);
		expect(surface.contains(notice)).toBe(false);
		expect(container.querySelector('[data-composer-shell]')?.contains(notice)).toBe(false);
		expect(surface.querySelector('[role="status"]')).toBeNull();
		expect(surface.className).toBe(surfaceMarkup);
		expect(onAvailabilityNoticeChange).toHaveBeenLastCalledWith(
			expect.objectContaining({
				notice: { kind: 'catalog-failed', message: 'Catalog unavailable' },
				onRetry: expect.any(Function),
			}),
		);
		expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Send message' }).disabled).toBe(
			true,
		);
		await fireEvent.keyDown(textarea, { key: 'Enter' });
		expect(onsubmit).not.toHaveBeenCalled();
		await fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
		expect(retry).toHaveBeenCalledOnce();
		expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Send message' }).disabled).toBe(
			false,
		);
		expect(container.querySelector('[data-composer-availability-notice]')).toBeNull();
		expect(onAvailabilityNoticeChange).toHaveBeenLastCalledWith(null);
		expect(screen.getByRole('textbox')).toBe(textarea);
		expect(surface.className).toBe(surfaceMarkup);
	});

	it('keeps cold catalog Retry visible across commands without republishing on ordinary keystrokes', async () => {
		const catalog = conversationalCatalog();
		const remote = catalog.forExecutor(remoteExecutor.id);
		remote.invalidate();
		remote.agentMetadata = {};
		remote.error = 'Catalog unavailable';
		vi.spyOn(catalog, 'refreshIfStale').mockResolvedValue();
		vi.spyOn(remote, 'refreshIfStale').mockResolvedValue();
		const retry = vi.spyOn(remote, 'forceRefresh').mockResolvedValue();
		const onAvailabilityNoticeChange = vi.fn();
		render(PromptComposerTestHost, {
			selectedExecutorId: remoteExecutor.id,
			executors: [localExecutor, remoteExecutor],
			catalog,
			onAvailabilityNoticeChange,
		});
		const textarea = screen.getByRole('textbox');
		await screen.findByText('Catalog unavailable');
		await waitFor(() => expect(onAvailabilityNoticeChange).toHaveBeenLastCalledWith(
			expect.objectContaining({ notice: { kind: 'catalog-failed', message: 'Catalog unavailable' } }),
		));
		const initialCalls = onAvailabilityNoticeChange.mock.calls.length;
		for (const text of ['o', 'or', 'ordinary']) {
			await fireEvent.input(textarea, { target: { value: text } });
		}
		expect(onAvailabilityNoticeChange).toHaveBeenCalledTimes(initialCalls);
		for (const text of ['/compact', '/rename x', '/fork', '']) {
			await fireEvent.input(textarea, { target: { value: text } });
			expect(screen.getByText('Catalog unavailable')).toBeTruthy();
			expect(screen.getByRole('button', { name: 'Retry' })).toBeTruthy();
		}
		await fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
		expect(retry).toHaveBeenCalledOnce();
	});

	it('suppresses a blocking-catalog notice when a hydrated native existing chat can send', async () => {
		const catalog = conversationalCatalog();
		const remote = catalog.forExecutor(remoteExecutor.id);
		remote.invalidate();
		remote.error = 'Catalog unavailable';
		vi.spyOn(catalog, 'refreshIfStale').mockResolvedValue();
		vi.spyOn(remote, 'refreshIfStale').mockResolvedValue();
		const onsubmit = vi.fn();
		const onAvailabilityNoticeChange = vi.fn();
		const { container } = render(PromptComposerTestHost, {
			selectedExecutorId: remoteExecutor.id,
			executors: [localExecutor, remoteExecutor],
			catalog,
			onsubmit,
			onAvailabilityNoticeChange,
		});
		const textarea = screen.getByRole('textbox');
		await fireEvent.input(textarea, { target: { value: 'Synthetic native retry input' } });
		const send = screen.getByRole<HTMLButtonElement>('button', { name: 'Send message' });
		await waitFor(() => expect(send.disabled).toBe(false));
		expect(container.querySelector('[data-composer-availability-notice]')).toBeNull();
		expect(screen.queryByText('Catalog unavailable')).toBeNull();
		await fireEvent.click(send);
		await fireEvent.keyDown(textarea, { key: 'Enter' });
		expect(onsubmit).toHaveBeenCalledTimes(2);
		expect(onAvailabilityNoticeChange).toHaveBeenLastCalledWith(null);
	});

	it('submits file mentions with click and Enter when the ready executor has no Files capability', async () => {
		const catalog = conversationalCatalog();
		catalog.forExecutor(remoteExecutor.id).lastValidatedAt = Date.now();
		vi.spyOn(catalog, 'refreshIfStale').mockResolvedValue();
		vi.spyOn(catalog.forExecutor(remoteExecutor.id), 'refreshIfStale').mockResolvedValue();
		const onsubmit = vi.fn();
		render(PromptComposerTestHost, {
			selectedExecutorId: remoteExecutor.id,
			executors: [localExecutor, remoteExecutor],
			catalog,
			onsubmit,
		});
		const textarea = screen.getByRole<HTMLTextAreaElement>('textbox');
		const text = 'Read @README.md';
		await inputAtCaret(textarea, text, text.length);
		const send = screen.getByRole<HTMLButtonElement>('button', { name: 'Send message' });
		expect(send.disabled).toBe(false);
		await fireEvent.click(send);
		expect(onsubmit).toHaveBeenCalledTimes(1);
		await fireEvent.keyDown(textarea, { key: 'Enter' });
		expect(onsubmit).toHaveBeenCalledTimes(2);
	});

	it('refreshes again when an unvalidated catalog is invalidated during its first load', async () => {
		const catalog = new ModelCatalogStore();
		const remote = catalog.forExecutor(remoteExecutor.id);
		remote.invalidate();
		const pending = Promise.withResolvers<void>();
		const refresh = vi.spyOn(remote, 'refreshIfStale').mockReturnValue(pending.promise);
		vi.spyOn(catalog, 'refreshIfStale').mockResolvedValue();
		render(PromptComposerTestHost, {
			selectedExecutorId: remoteExecutor.id,
			executors: [localExecutor, remoteExecutor],
			catalog,
		});
		try {
			await waitFor(() => expect(refresh).toHaveBeenCalledTimes(1));
			expect(remote.lastValidatedAt).toBeNull();
			remote.invalidate();
			await waitFor(() => expect(refresh).toHaveBeenCalledTimes(2));
			expect(
				screen.getByRole<HTMLButtonElement>('button', { name: 'Loading models...' }).disabled,
			).toBe(true);
		} finally {
			pending.resolve();
		}
	});

	it('renders without a surface shadow', () => {
		const { container } = render(PromptComposerTestHost, {
			selectedChatId: 'chat-1',
			selectedStatus: 'running',
		});
		const composer = container.querySelector('[data-composer]');

		expect(composer?.className).toContain('shadow-none');
		expect(composer?.className).not.toContain('shadow-sm');
	});

	it('measures content once after an input update', async () => {
		render(PromptComposerTestHost, { selectedChatId: 'chat-single-input-measurement' });
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
		const measure = vi.fn(() => 96);
		Object.defineProperty(textarea, 'scrollHeight', { configurable: true, get: measure });
		await fireEvent.input(textarea, { target: { value: 'First line\nSecond line' } });
		expect(measure).toHaveBeenCalledOnce();
		expect(textarea.style.height).toBe('96px');
	});

	it('keeps the last Source height until the shared composer is visible again', async () => {
		const { rerender } = render(PromptComposerTestHost, { selectedChatId: 'chat-hidden-fit' });
		const textarea = screen.getByRole<HTMLTextAreaElement>('textbox');
		Object.defineProperty(textarea, 'scrollHeight', {
			get: () => textarea.value.includes('\n') ? 120 : 52,
		});
		await fireEvent.input(textarea, { target: { value: 'First line' } });
		expect(textarea.style.height).toBe('52px');

		const layoutRead = vi.spyOn(textarea, 'getClientRects');
		window.dispatchEvent(new Event('resize'));
		await rerender({ isVisible: false });
		await fireEvent.click(screen.getByTestId('append-draft'));
		await nextAnimationFrame();
		window.dispatchEvent(new Event('resize'));
		await nextAnimationFrame();
		expect(layoutRead).not.toHaveBeenCalled();
		expect(textarea.style.height).toBe('52px');

		await rerender({ isVisible: true });
		expect(textarea.value).toBe('First line\n\nAppended review block');
		expect(textarea.style.height).toBe('120px');
	});

	it('ignores a saved manual height and leaves the composer entirely content-sized', async () => {
		localStorage.setItem('composerHeight', '300');
		render(PromptComposerTestHost, { selectedChatId: 'chat-no-manual-height' });
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
		Object.defineProperty(textarea, 'scrollHeight', {
			configurable: true,
			get: () => (textarea.value ? 100 : 52),
		});
		await fireEvent.input(textarea, { target: { value: 'Synthetic multiline draft' } });
		expect(textarea.style.height).toBe('100px');
		await fireEvent.input(textarea, { target: { value: '' } });
		expect(textarea.style.height).toBe('52px');
		expect(textarea.getAttribute('rows')).toBe('1');
		expect(screen.queryByRole('slider', { name: 'Resize message composer' })).toBeNull();
	});

	it('removes stale content height when the draft is cleared programmatically', async () => {
		render(PromptComposerTestHost, {
			selectedChatId: 'chat-programmatic-clear',
			selectedStatus: 'running',
		});
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
		Object.defineProperty(textarea, 'scrollHeight', {
			configurable: true,
			get: () => (textarea.value ? 420 : 52),
		});

		await fireEvent.input(textarea, { target: { value: 'A long prompt' } });
		expect(textarea.style.height).toBe('420px');

		await fireEvent.click(screen.getByTestId('clear-draft'));

		expect(textarea.value).toBe('');
		expect(textarea.style.height).toBe('52px');
	});

	it('does not resync attachment URLs for text-only draft changes', async () => {
		const syncUrls = vi.spyOn(ImageAttachmentState.prototype, 'syncUrls');
		try {
			const { container } = render(PromptComposerTestHost, {
				selectedChatId: 'chat-attachment-sync',
			});
			const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
			const attachment = new File(['notes'], 'notes.pdf', { type: 'application/pdf' });

			await fireEvent.change(container.querySelector('input[type="file"]') as HTMLInputElement, {
				target: { files: [attachment] },
			});
			await waitFor(() => expect(syncUrls).toHaveBeenCalledTimes(1));

			await fireEvent.input(textarea, { target: { value: 'Text-only change' } });
			await nextAnimationFrame();
			expect(syncUrls).toHaveBeenCalledTimes(1);

			await fireEvent.click(screen.getByRole('button', { name: /notes\.pdf/ }));
			await waitFor(() => expect(syncUrls).toHaveBeenCalledTimes(2));
		} finally {
			syncUrls.mockRestore();
		}
	});

	it('keeps automatic snippet triggers disabled when closing a literal expanded editor', async () => {
		render(PromptComposerTestHost, { selectedChatId: 'chat-literal-expanded', executionPolicy: 'literal' });
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
		await fireEvent.click(screen.getByRole('button', { name: 'Open expanded composer' }));
		const editor = await screen.findByRole('textbox', { name: 'Expanded composer text' }) as HTMLTextAreaElement;
		const source = 'case x in x) true ;;';
		editor.value = source;
		editor.setSelectionRange(source.length, source.length);
		await fireEvent.input(editor);
		await fireEvent.pointerUp(editor);
		await fireEvent.keyDown(editor, { key: 'Escape' });
		await waitFor(() => expect(document.activeElement).toBe(textarea));
		expect(textarea.value).toBe(source);
		expect(screen.queryByRole('option', { name: /^review/ })).toBeNull();
		expect(screen.queryByRole('dialog')).toBeNull();
		expect(snippetsApi.expandSnippet).not.toHaveBeenCalled();
	});

	it('opens a live expanded editor and restores directional selection on Escape', async () => {
		const chatId = 'chat-expanded-live';
		localStorage.removeItem(chatDraftStorageKey(chatId));
		const { rerender } = render(PromptComposerTestHost, {
			selectedChatId: chatId,
			composerEditorOpenRequestId: 0,
		});
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
		await fireEvent.input(textarea, { target: { value: 'alpha\nbeta' } });
		textarea.setSelectionRange(2, 7, 'backward');

		await rerender({ selectedChatId: chatId, composerEditorOpenRequestId: 1 });
		const editor = (await screen.findByRole('textbox', {
			name: 'Expanded composer text',
		})) as HTMLTextAreaElement;
		expect(editor.value).toBe('alpha\nbeta');
		editor.value = 'alpha\nbeta\ngamma';
		editor.setSelectionRange(3, 16, 'backward');
		await fireEvent.input(editor);
		await fireEvent.pointerUp(editor);
		await waitFor(() => expect(textarea.value).toBe('alpha\nbeta\ngamma'));
		await waitFor(() =>
			expect(localStorage.getItem(chatDraftStorageKey(chatId))).toBe('alpha\nbeta\ngamma'),
		);

		await fireEvent.keyDown(editor, { key: 'Escape' });
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		await waitFor(() => expect(document.activeElement).toBe(textarea));
		expect(textarea.selectionStart).toBe(3);
		expect(textarea.selectionEnd).toBe(16);
		expect(textarea.selectionDirection).toBe('backward');
		localStorage.removeItem(chatDraftStorageKey(chatId));
	});

	it('synchronizes external composer changes without echoing a second revision', async () => {
		render(PromptComposerTestHost, { selectedChatId: 'chat-expanded-external' });
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
		await fireEvent.input(textarea, { target: { value: 'before' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Open expanded composer' }));
		const editor = await screen.findByRole('textbox', { name: 'Expanded composer text' });
		await fireEvent.input(textarea, { target: { value: 'external replacement' } });

		await waitFor(() => expect((editor as HTMLTextAreaElement).value).toBe('external replacement'));
	});

	it('opens and refocuses the existing editor from monotonic workspace requests', async () => {
		const { rerender } = render(PromptComposerTestHost, {
			selectedChatId: 'chat-expanded-request',
			composerEditorOpenRequestId: 0,
		});

		await rerender({
			selectedChatId: 'chat-expanded-request',
			composerEditorOpenRequestId: 1,
		});
		const editor = await screen.findByRole('textbox', { name: 'Expanded composer text' });
		await waitFor(() => expect(document.activeElement).toBe(editor));
		screen.getByRole('button', { name: 'Close expanded editor' }).focus();

		await rerender({
			selectedChatId: 'chat-expanded-request',
			isVisible: false,
			isPresented: true,
			composerEditorOpenRequestId: 2,
		});
		expect(screen.getAllByRole('dialog')).toHaveLength(1);
		await waitFor(() => expect(document.activeElement).toBe(editor));

		await fireEvent.click(screen.getByRole('button', { name: 'Close expanded editor' }));
		await rerender({
			selectedChatId: 'chat-expanded-request',
			isVisible: true,
			isPresented: true,
			composerEditorOpenRequestId: 2,
		});
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
	});

	it('distinguishes modal interactivity from Chat surface presentation', async () => {
		const chatId = 'chat-expanded-presentation';
		const { rerender } = render(PromptComposerTestHost, {
			selectedChatId: chatId,
			isVisible: true,
			isPresented: true,
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Open expanded composer' }));
		await screen.findByRole('dialog');

		await rerender({ selectedChatId: chatId, isVisible: false, isPresented: true });
		expect(screen.getByRole('dialog')).toBeTruthy();

		await rerender({ selectedChatId: chatId, isVisible: false, isPresented: false });
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
	});

	it('closes on chat switch and rejects late writes from the outgoing editor', async () => {
		const firstChatId = 'chat-expanded-switch-a';
		const secondChatId = 'chat-expanded-switch-b';
		const { rerender } = render(PromptComposerTestHost, { selectedChatId: firstChatId });
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
		await fireEvent.input(textarea, { target: { value: 'first draft' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Open expanded composer' }));
		await screen.findByRole('dialog');

		await rerender({ selectedChatId: secondChatId });
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		await fireEvent.input(textarea, { target: { value: 'second draft' } });
		emitLastPromptEditorTextChange('stale first-chat write');

		expect(textarea.value).toBe('second draft');
		await waitFor(() =>
			expect(localStorage.getItem(chatDraftStorageKey(secondChatId))).toBe('second draft'),
		);
		expect(localStorage.getItem(chatDraftStorageKey(secondChatId))).not.toBe(
			'stale first-chat write',
		);
		localStorage.removeItem(chatDraftStorageKey(firstChatId));
		localStorage.removeItem(chatDraftStorageKey(secondChatId));
	});

	it('routes exact enabled Ctrl+Enter through steer-preferred submission', async () => {
		const onsubmit = vi.fn();
		const onSteerPreferredSubmit = vi.fn();
		render(PromptComposerTestHost, { onsubmit, onSteerPreferredSubmit });
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
		await fireEvent.input(textarea, { target: { value: 'Focus on the failing test' } });
		const event = new KeyboardEvent('keydown', {
			key: 'Enter',
			ctrlKey: true,
			bubbles: true,
			cancelable: true,
		});

		textarea.dispatchEvent(event);

		expect(event.defaultPrevented).toBe(true);
		expect(onSteerPreferredSubmit).toHaveBeenCalledOnce();
		expect(onsubmit).not.toHaveBeenCalled();
	});

	it('uses the shared button and keyboard gate for image-only submission', async () => {
		const onsubmit = vi.fn();
		const onSteerPreferredSubmit = vi.fn();
		const { container } = render(PromptComposerTestHost, { onsubmit, onSteerPreferredSubmit });
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
		const input = container.querySelector('input[type="file"]') as HTMLInputElement;
		const image = new File(['image'], 'capture.png', { type: 'image/png' });

		await fireEvent.change(input, { target: { files: [image] } });
		const send = screen.getByRole('button', { name: 'Send message' }) as HTMLButtonElement;
		expect(send.disabled).toBe(false);

		await fireEvent.click(send);
		await fireEvent.keyDown(textarea, { key: 'Enter' });
		await fireEvent.keyDown(textarea, { key: 'Enter', ctrlKey: true });

		expect(onsubmit).toHaveBeenCalledTimes(2);
		expect(onSteerPreferredSubmit).toHaveBeenCalledOnce();
	});

	it('leaves Ctrl+Enter native when steer preference is disabled', async () => {
		const onsubmit = vi.fn();
		const onSteerPreferredSubmit = vi.fn();
		render(PromptComposerTestHost, {
			steerWithCtrlEnter: false,
			onsubmit,
			onSteerPreferredSubmit,
		});
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
		await fireEvent.input(textarea, { target: { value: 'Keep editing' } });
		const event = new KeyboardEvent('keydown', {
			key: 'Enter',
			ctrlKey: true,
			bubbles: true,
			cancelable: true,
		});

		textarea.dispatchEvent(event);

		expect(event.defaultPrevented).toBe(false);
		expect(onSteerPreferredSubmit).not.toHaveBeenCalled();
		expect(onsubmit).not.toHaveBeenCalled();
	});

	it('disables writing assistance on mount with an attached hardware keyboard', () => {
		window.__GARCON_NATIVE__ = {
			version: 1,
			requestServerChooser() {},
			keyboard: {
				setSteerShortcutActive() {},
				environment: () => ({ hardwareConnected: true, softwareHeight: 0 }),
			},
		};
		render(PromptComposerTestHost);
		const editor = screen.getByRole('textbox');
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
		render(PromptComposerTestHost);
		const editor = screen.getByRole('textbox');
		const attributes = () =>
			['autocorrect', 'autocapitalize', 'spellcheck', 'writingsuggestions'].map(key => editor.getAttribute(key));
		const defaults = attributes();
		expect(editor.getAttribute('autocapitalize')).toBeNull();
		update(true);
		await waitFor(() => expect(attributes()).toEqual(['off', 'none', 'false', 'false']));
		update(false);
		await waitFor(() => expect(attributes()).toEqual(defaults));
	});

	it.each([true, false])('deduplicates Ctrl+Enter with native first=%s', async nativeFirst => {
		mockNativeKeyboard();
		const onSteerPreferredSubmit = vi.fn();
		render(PromptComposerTestHost, { onSteerPreferredSubmit });
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
		await inputAtCaret(textarea, 'Draft', 5);
		textarea.focus();
		const now = vi.spyOn(performance, 'now').mockReturnValue(100);
		if (nativeFirst) dispatchNativeSteer();
		await fireEvent.keyDown(textarea, { key: 'Enter', ctrlKey: true });
		if (!nativeFirst) dispatchNativeSteer();
		expect(onSteerPreferredSubmit).toHaveBeenCalledOnce();
		now.mockReturnValue(150);
		dispatchNativeSteer();
		expect(onSteerPreferredSubmit).toHaveBeenCalledTimes(2);
		now.mockRestore();
	});

	it('pairs only admitted shortcuts one to one across native and DOM bursts', async () => {
		mockNativeKeyboard();
		const onSteerPreferredSubmit = vi.fn();
		render(PromptComposerTestHost, { onSteerPreferredSubmit });
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
		textarea.focus();
		const now = vi.spyOn(performance, 'now').mockReturnValue(100);
		const enter = () => fireEvent.keyDown(textarea, { key: 'Enter', ctrlKey: true });
		try {
			dispatchNativeSteer();
			expect(onSteerPreferredSubmit).not.toHaveBeenCalled();
			await inputAtCaret(textarea, 'Draft', 5);
			now.mockReturnValue(110);
			await enter();
			expect(onSteerPreferredSubmit).toHaveBeenCalledOnce();
			now.mockReturnValue(200);
			dispatchNativeSteer();
			dispatchNativeSteer();
			expect(onSteerPreferredSubmit).toHaveBeenCalledTimes(3);
			await enter();
			await enter();
			expect(onSteerPreferredSubmit).toHaveBeenCalledTimes(3);
		} finally {
			now.mockRestore();
		}
	});

	it('preserves rapid same-source presses and Cmd+Enter on native hosts', async () => {
		mockNativeKeyboard();
		const onSteerPreferredSubmit = vi.fn();
		render(PromptComposerTestHost, { onSteerPreferredSubmit });
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
		await inputAtCaret(textarea, 'Draft', 5);
		textarea.focus();
		const now = vi.spyOn(performance, 'now').mockReturnValue(100);
		try {
			await fireEvent.keyDown(textarea, { key: 'Enter', ctrlKey: true });
			now.mockReturnValue(110);
			await fireEvent.keyDown(textarea, { key: 'Enter', metaKey: true });
			await fireEvent.keyDown(textarea, { key: 'Enter', ctrlKey: true });
			expect(onSteerPreferredSubmit).toHaveBeenCalledTimes(3);
			dispatchNativeSteer();
			expect(onSteerPreferredSubmit).toHaveBeenCalledTimes(3);
			dispatchNativeSteer();
			expect(onSteerPreferredSubmit).toHaveBeenCalledTimes(3);
			dispatchNativeSteer();
			dispatchNativeSteer();
			expect(onSteerPreferredSubmit).toHaveBeenCalledTimes(5);
		} finally {
			now.mockRestore();
		}
	});

	it('routes the native steering action through the focused composer', async () => {
		const onsubmit = vi.fn();
		const onSteerPreferredSubmit = vi.fn();
		mockNativeKeyboard();
		render(PromptComposerTestHost, { onsubmit, onSteerPreferredSubmit });
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
		await inputAtCaret(textarea, 'Steer the running turn', 22);
		textarea.focus();

		dispatchNativeSteer();

		expect(onSteerPreferredSubmit).toHaveBeenCalledOnce();
		expect(onsubmit).not.toHaveBeenCalled();
	});

	it('honors the steering preference and composer focus for native actions', async () => {
		const onSteerPreferredSubmit = vi.fn();
		const setSteerShortcutActive = mockNativeKeyboard();
		const { rerender } = render(PromptComposerTestHost, {
			steerWithCtrlEnter: false,
			onSteerPreferredSubmit,
		});
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
		await inputAtCaret(textarea, 'Keep editing', 12);
		textarea.focus();
		const dispatch = dispatchNativeSteer;
		await waitFor(() => expect(setSteerShortcutActive).toHaveBeenLastCalledWith(false));
		dispatch();
		expect(onSteerPreferredSubmit).not.toHaveBeenCalled();

		await rerender({ steerWithCtrlEnter: true, onSteerPreferredSubmit });
		await fireEvent.focusOut(textarea);
		screen.getByTestId('append-draft').focus();
		await waitFor(() => expect(setSteerShortcutActive).toHaveBeenLastCalledWith(false));
		dispatch();
		expect(onSteerPreferredSubmit).not.toHaveBeenCalled();
		textarea.focus();
		await waitFor(() => expect(setSteerShortcutActive).toHaveBeenLastCalledWith(true));
		dispatch();
		expect(onSteerPreferredSubmit).toHaveBeenCalledOnce();
	});

	it('does not steer over a completion menu from a native action', async () => {
		const onsubmit = vi.fn();
		const onSteerPreferredSubmit = vi.fn();
		const setSteerShortcutActive = mockNativeKeyboard();
		render(PromptComposerTestHost, { onsubmit, onSteerPreferredSubmit });
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
		await inputAtCaret(textarea, '/', 1);
		await screen.findByText('/compact');
		textarea.focus();
		await waitFor(() => expect(setSteerShortcutActive).toHaveBeenLastCalledWith(false));

		dispatchNativeSteer();

		expect(onSteerPreferredSubmit).not.toHaveBeenCalled();
		expect(onsubmit).not.toHaveBeenCalled();
	});

	it('blocks native steering during composition and while the source is read-only', async () => {
		const onSteerPreferredSubmit = vi.fn();
		const setSteerShortcutActive = mockNativeKeyboard();
		render(PromptComposerTestHost, { onSteerPreferredSubmit });
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
		await inputAtCaret(textarea, 'Composing text', 14);
		textarea.focus();
		const dispatch = dispatchNativeSteer;

		await fireEvent.compositionStart(textarea);
		await waitFor(() => expect(setSteerShortcutActive).toHaveBeenLastCalledWith(false));
		dispatch();
		expect(onSteerPreferredSubmit).not.toHaveBeenCalled();
		await fireEvent.compositionEnd(textarea);
		await waitFor(() => expect(setSteerShortcutActive).toHaveBeenLastCalledWith(true));
		textarea.readOnly = true;
		dispatch();
		expect(onSteerPreferredSubmit).not.toHaveBeenCalled();
		textarea.readOnly = false;
		dispatch();
		expect(onSteerPreferredSubmit).toHaveBeenCalledOnce();
	});

	it('ignores native-key events without the iOS keyboard capability', async () => {
		const onSteerPreferredSubmit = vi.fn();
		render(PromptComposerTestHost, { onSteerPreferredSubmit });
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
		await inputAtCaret(textarea, 'Ordinary browser', 16);
		textarea.focus();
		dispatchNativeSteer();
		expect(onSteerPreferredSubmit).not.toHaveBeenCalled();
	});

	it('resets composition and native activation on chat switch', async () => {
		const onSteerPreferredSubmit = vi.fn();
		const setSteerShortcutActive = mockNativeKeyboard();
		const { rerender } = render(PromptComposerTestHost, {
			selectedChatId: 'native-composition-a',
			onSteerPreferredSubmit,
		});
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
		await inputAtCaret(textarea, 'First chat', 10);
		textarea.focus();
		await fireEvent.compositionStart(textarea);
		await waitFor(() => expect(setSteerShortcutActive).toHaveBeenLastCalledWith(false));

		await rerender({ selectedChatId: 'native-composition-b', onSteerPreferredSubmit });
		await waitFor(() => expect(setSteerShortcutActive).toHaveBeenLastCalledWith(true));
		await inputAtCaret(textarea, 'Second chat', 11);
		dispatchNativeSteer();
		expect(onSteerPreferredSubmit).toHaveBeenCalledOnce();
	});

	it('deactivates the native shortcut when the focused composer unmounts', async () => {
		const setSteerShortcutActive = mockNativeKeyboard();
		const { unmount } = render(PromptComposerTestHost);
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
		await inputAtCaret(textarea, 'Focused draft', 13);
		textarea.focus();
		await waitFor(() => expect(setSteerShortcutActive).toHaveBeenLastCalledWith(true));

		unmount();

		await waitFor(() => expect(setSteerShortcutActive).toHaveBeenLastCalledWith(false));
	});

	it('requires a ready non-empty presented draft for native steering', async () => {
		const onsubmit = vi.fn();
		const onSteerPreferredSubmit = vi.fn();
		const setSteerShortcutActive = mockNativeKeyboard();
		const { rerender } = render(PromptComposerTestHost, { onsubmit, onSteerPreferredSubmit });
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
		textarea.focus();
		dispatchNativeSteer();
		expect(onSteerPreferredSubmit).not.toHaveBeenCalled();
		expect(onsubmit).not.toHaveBeenCalled();

		await inputAtCaret(textarea, 'Blocked draft', 13);
		await rerender({ selectedStatus: 'draft', directAdmissionPending: true, onsubmit, onSteerPreferredSubmit });
		dispatchNativeSteer();
		expect(onSteerPreferredSubmit).not.toHaveBeenCalled();
		await rerender({ selectedStatus: 'running', directAdmissionPending: false, onsubmit, onSteerPreferredSubmit });
		dispatchNativeSteer();
		expect(onSteerPreferredSubmit).toHaveBeenCalledOnce();
		expect(onsubmit).not.toHaveBeenCalled();

		await rerender({ isPresented: false, onsubmit, onSteerPreferredSubmit });
		await waitFor(() => expect(setSteerShortcutActive).toHaveBeenLastCalledWith(false));
		dispatchNativeSteer();
		expect(onSteerPreferredSubmit).toHaveBeenCalledOnce();
	});

	it.each([
		{ steerWithCtrlEnter: true, steers: true },
		{ steerWithCtrlEnter: false, steers: false },
	])(
		'routes Cmd+Enter by steering preference ($steerWithCtrlEnter)',
		async ({ steerWithCtrlEnter, steers }) => {
			const onsubmit = vi.fn();
			const onSteerPreferredSubmit = vi.fn();
			render(PromptComposerTestHost, {
				steerWithCtrlEnter,
				onsubmit,
				onSteerPreferredSubmit,
			});
			const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
			await fireEvent.input(textarea, { target: { value: 'Steer or send from Cmd' } });
			const event = new KeyboardEvent('keydown', {
				key: 'Enter',
				metaKey: true,
				bubbles: true,
				cancelable: true,
			});

			textarea.dispatchEvent(event);

			expect(event.defaultPrevented).toBe(true);
			expect(onSteerPreferredSubmit).toHaveBeenCalledTimes(steers ? 1 : 0);
			expect(onsubmit).toHaveBeenCalledTimes(steers ? 0 : 1);
		},
	);

	describe('mobile layout composer shortcuts', () => {
		it('keeps Enter and Shift+Enter as newline by default while Cmd+Enter steers and Send button submits', async () => {
			const onsubmit = vi.fn();
			const onSteerPreferredSubmit = vi.fn();
			render(PromptComposerTestHost, {
				isMobile: true,
				sendByShiftEnter: true,
				mobileSendKey: 'none',
				onsubmit,
				onSteerPreferredSubmit,
			});
			const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
			await fireEvent.input(textarea, { target: { value: 'Narrow window draft' } });

			expect(await fireEvent.keyDown(textarea, { key: 'Enter' })).toBe(true);
			expect(await fireEvent.keyDown(textarea, { key: 'Enter', shiftKey: true })).toBe(true);
			expect(onsubmit).not.toHaveBeenCalled();

			await fireEvent.keyDown(textarea, { key: 'Enter', metaKey: true });
			expect(onSteerPreferredSubmit).toHaveBeenCalledOnce();
			expect(onsubmit).not.toHaveBeenCalled();

			await fireEvent.click(screen.getByRole('button', { name: 'Send message' }));
			expect(onsubmit).toHaveBeenCalledOnce();
		});

		it('sends hardware Shift+Enter for shift-enter and guards software keyboard Return', async () => {
			const onsubmit = vi.fn();
			const { rerender } = render(PromptComposerTestHost, {
				isMobile: true,
				mobileSendKey: 'shift-enter',
				keyboardHeight: 340,
				onsubmit,
			});
			const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
			await fireEvent.input(textarea, { target: { value: 'iPhone software Return' } });

			const autoCapitalReturn = new KeyboardEvent('keydown', {
				key: 'Enter',
				shiftKey: true,
				bubbles: true,
				cancelable: true,
			});
			textarea.dispatchEvent(autoCapitalReturn);
			expect(autoCapitalReturn.defaultPrevented).toBe(false);
			expect(onsubmit).not.toHaveBeenCalled();

			await rerender({
				isMobile: true,
				mobileSendKey: 'shift-enter',
				keyboardHeight: 0,
				onsubmit,
			});
			const hardwareShiftEnter = new KeyboardEvent('keydown', {
				key: 'Enter',
				shiftKey: true,
				bubbles: true,
				cancelable: true,
			});
			textarea.dispatchEvent(hardwareShiftEnter);
			expect(hardwareShiftEnter.defaultPrevented).toBe(true);
			expect(onsubmit).toHaveBeenCalledOnce();
			expect(await fireEvent.keyDown(textarea, { key: 'Enter' })).toBe(true);
		});

		it('sends on Enter and leaves Shift+Enter newline when mobileSendKey is enter', async () => {
			const onsubmit = vi.fn();
			render(PromptComposerTestHost, {
				isMobile: true,
				mobileSendKey: 'enter',
				keyboardHeight: 340,
				onsubmit,
			});
			const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
			await fireEvent.input(textarea, { target: { value: 'Mobile Enter send' } });

			expect(await fireEvent.keyDown(textarea, { key: 'Enter', shiftKey: false })).toBe(false);
			expect(onsubmit).toHaveBeenCalledOnce();
			expect(await fireEvent.keyDown(textarea, { key: 'Enter', shiftKey: true })).toBe(true);
			expect(onsubmit).toHaveBeenCalledOnce();
		});

		it('guards auto-capitalized Shift+Enter on wide iPad desktop layout while keyboard is open', async () => {
			const onsubmit = vi.fn();
			const { rerender } = render(PromptComposerTestHost, {
				isMobile: false,
				sendByShiftEnter: true,
				keyboardHeight: 340,
				onsubmit,
			});
			const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
			await fireEvent.input(textarea, { target: { value: 'Wide iPad docked keyboard' } });

			expect(await fireEvent.keyDown(textarea, { key: 'Enter', shiftKey: true })).toBe(true);
			expect(onsubmit).not.toHaveBeenCalled();

			await rerender({
				isMobile: false,
				sendByShiftEnter: true,
				keyboardHeight: 0,
				onsubmit,
			});
			expect(await fireEvent.keyDown(textarea, { key: 'Enter', shiftKey: true })).toBe(false);
			expect(onsubmit).toHaveBeenCalledOnce();
		});
	});

	it('applies the shared submit gate before Ctrl+Enter steering', async () => {
		const onSteerPreferredSubmit = vi.fn();
		const { rerender } = render(PromptComposerTestHost, { onSteerPreferredSubmit });
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;

		await fireEvent.keyDown(textarea, { key: 'Enter', ctrlKey: true });
		expect(onSteerPreferredSubmit).not.toHaveBeenCalled();

		await rerender({ directAdmissionPending: true, onSteerPreferredSubmit });
		await fireEvent.input(textarea, { target: { value: 'Wait for admission' } });
		await fireEvent.keyDown(textarea, { key: 'Enter', ctrlKey: true });
		expect(onSteerPreferredSubmit).not.toHaveBeenCalled();
	});

	it('gives completion menus first refusal over Ctrl+Enter', async () => {
		const onsubmit = vi.fn();
		const onSteerPreferredSubmit = vi.fn();
		render(PromptComposerTestHost, { onsubmit, onSteerPreferredSubmit });
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
		await inputAtCaret(textarea, '/', 1);
		await screen.findByText('/compact');

		await fireEvent.keyDown(textarea, { key: 'Enter', ctrlKey: true });

		expect(onSteerPreferredSubmit).not.toHaveBeenCalled();
		expect(onsubmit).not.toHaveBeenCalled();
	});

	it.each([false, true])(
		'uses the shared submission gate for bare /goal with admission pending=%s',
		async (directAdmissionPending) => {
			const commands = vi.spyOn(commandsApi, 'getSlashCommands').mockResolvedValue([]);
			try {
				const onsubmit = vi.fn();
				render(PromptComposerTestHost, {
					selectedAgentId: 'codex',
					directAdmissionPending,
					onsubmit,
				});
				const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
				await inputAtCaret(textarea, '/goal', 5);
				await screen.findByText('No matching commands');

				await fireEvent.keyDown(textarea, { key: 'Enter' });
				expect(onsubmit).toHaveBeenCalledTimes(directAdmissionPending ? 0 : 1);
				expect(textarea.value).toBe('/goal');

				await fireEvent.click(screen.getByRole('button', { name: 'Send message' }));
				expect(onsubmit).toHaveBeenCalledTimes(directAdmissionPending ? 0 : 2);
			} finally {
				commands.mockRestore();
			}
		},
	);

	it('resizes and reveals a draft block appended from another surface', async () => {
		const { rerender } = render(PromptComposerTestHost, {
			selectedChatId: 'chat-append',
			selectedStatus: 'running',
		});
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
		Object.defineProperty(textarea, 'scrollHeight', { configurable: true, value: 420 });
		textarea.style.height = '48px';

		await fireEvent.click(screen.getByTestId('append-draft'));
		await nextAnimationFrame();

		expect(textarea.value).toBe('Appended review block');
		expect(textarea.style.height).toBe('420px');
		expect(textarea.scrollTop).toBe(420);

		textarea.scrollTop = 100;
		await rerender({
			selectedChatId: 'chat-append',
			selectedStatus: 'running',
			isVisible: false,
		});
		await rerender({
			selectedChatId: 'chat-append',
			selectedStatus: 'running',
			isVisible: true,
		});
		await nextAnimationFrame();

		expect(textarea.scrollTop).toBe(100);
	});

	it('keeps pane focus on chat switch until explicit navigation requests the composer', async () => {
		const outsideButton = document.createElement('button');
		outsideButton.dataset.testid = 'outside-focus';
		outsideButton.textContent = 'Outside focus';
		document.body.append(outsideButton);

		const { rerender } = render(PromptComposerTestHost, {
			selectedChatId: 'chat-1',
			selectedStatus: 'running',
		});
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;

		await expectComposerFocus(textarea);

		outsideButton.focus();
		expect(document.activeElement).toBe(outsideButton);

		await rerender({
			selectedChatId: 'chat-2',
			selectedStatus: 'running',
		});
		await nextAnimationFrame();
		expect(document.activeElement).toBe(outsideButton);

		await rerender({ focusRequestToken: 1 });
		await expectComposerFocus(textarea);
	});

	it('does not recenter the sidebar when the composer receives focus', async () => {
		render(PromptComposerTestHost, { selectedChatId: 'chat-focus-without-recenter' });
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;

		await expectComposerFocus(textarea);
		await fireEvent.focus(textarea);

		expect(screen.getByTestId('sidebar-recenter-request-count').textContent).toBe('0');
	});

	it.each(['conversation', 'literal'] as const)('validates retained attachments by capability, not %s policy', async (executionPolicy) => {
		const onsubmit = vi.fn();
		const { container, rerender } = render(PromptComposerTestHost, { onsubmit, executionPolicy });
		const input = screen.getByRole('textbox');
		await fireEvent.input(input, { target: { value: 'synthetic command' } });
		await fireEvent.change(container.querySelector('input[type="file"]')!, {
			target: { files: [new File(['notes'], 'notes.pdf', { type: 'application/pdf' })] },
		});
		const send = screen.getByRole<HTMLButtonElement>('button', { name: 'Send message' });
		expect(send.disabled).toBe(false);
		await rerender({ fileAttachmentMimeTypes: [] });
		expect(await screen.findByText(/Remove attachments before submitting/)).toBeTruthy();
		expect(send.disabled).toBe(true);
		await fireEvent.click(send);
		await fireEvent.keyDown(input, { key: 'Enter' });
		await fireEvent.keyDown(input, { key: 'Enter', ctrlKey: true });
		expect(onsubmit).not.toHaveBeenCalled();
		await rerender({ fileAttachmentMimeTypes: ['application/pdf'] });
		expect(send.disabled).toBe(false);
		expect(screen.queryByText(/Remove attachments before submitting/)).toBeNull();
	});

	it('names permission and thinking controls by purpose and active value', () => {
		render(PromptComposerTestHost);

		expect(screen.getByRole('button', { name: 'Permission mode: Default' })).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Thinking effort: Default' })).toBeTruthy();
	});

	it('hides Amp effort across persisted selections and live agent transitions', async () => {
		const { rerender } = render(PromptComposerTestHost, {
			selectedAgentId: 'amp',
			selectedThinkingMode: 'high',
			selectableAgents: ['claude', 'amp'],
		});

		expect(screen.queryByRole('button', { name: /Thinking effort/ })).toBeNull();

		await rerender({ selectedAgentId: 'claude', selectedThinkingMode: 'high' });
		expect(screen.getByRole('button', { name: 'Thinking effort: High' })).toBeTruthy();

		await rerender({ selectedAgentId: 'amp', selectedThinkingMode: 'high' });
		expect(screen.queryByRole('button', { name: /Thinking effort/ })).toBeNull();
	});

	it('keeps the next draft editable but blocks sending during direct admission', async () => {
		const onsubmit = vi.fn();
		const { rerender } = render(PromptComposerTestHost, {
			selectedChatId: 'chat-admitting',
			selectedStatus: 'running',
			directAdmissionPending: true,
			onsubmit,
		});
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
		await fireEvent.input(textarea, { target: { value: 'queue this next' } });

		const model = screen.getByRole<HTMLButtonElement>('button', { name: 'Claude Opus' });
		expect(model.disabled).toBe(true);
		expect(textarea.disabled).toBe(false);
		expect(
			(screen.getByRole('button', { name: 'Send message' }) as HTMLButtonElement).disabled,
		).toBe(true);
		await fireEvent.keyDown(textarea, { key: 'Enter' });
		expect(onsubmit).not.toHaveBeenCalled();

		await rerender({
			directAdmissionPending: false,
			selectedIsProcessing: true,
		});
		const queueButton = screen.getByRole('button', { name: 'Queue message' }) as HTMLButtonElement;
		expect(model.disabled).toBe(false);
		expect(queueButton.disabled).toBe(false);
		await fireEvent.click(queueButton);
		expect(onsubmit).toHaveBeenCalledOnce();
	});

	it('accepts every dropped file type for agents that read attachments from disk', async () => {
		const { container } = render(PromptComposerTestHost);
		const composer = container.querySelector('[data-composer]');
		if (!composer) throw new Error('Missing composer');
		const transfer = new DataTransfer();
		transfer.items.add(new File(['sheet'], 'budget.xlsx', { type: '' }));
		transfer.items.add(new File(['a,b'], 'table.csv', { type: 'application/vnd.ms-excel' }));
		transfer.items.add(new File(['archive'], 'bundle.zip', { type: 'application/zip' }));

		await fireEvent.drop(composer, { dataTransfer: transfer });
		expect(screen.getByTestId('composer-attachment-count').textContent).toBe('3');
	});

	it('accepts multiple files across the composer and keeps the overlay out of hit testing', async () => {
		const { container } = render(PromptComposerTestHost, {
			fileAttachmentMimeTypes: ['text/markdown'],
		});
		const composer = container.querySelector('[data-composer]');
		if (!composer) throw new Error('Missing composer');
		const transfer = new DataTransfer();
		transfer.items.add(new File(['image'], 'dropped.png', { type: 'image/png' }));
		transfer.items.add(new File(['notes'], 'notes.md', { type: '' }));
		transfer.items.add(new File(['archive'], 'unsupported.zip', { type: 'application/zip' }));

		await fireEvent.dragEnter(composer, { dataTransfer: transfer });
		await fireEvent.dragOver(composer, { dataTransfer: transfer });
		const overlay = screen.getByText('Drop files here').closest('[data-attachment-drop-overlay]');
		expect(overlay?.classList.contains('pointer-events-none')).toBe(true);
		expect(overlay?.getAttribute('data-slot')).toBe('composer-attachment-drop-overlay');
		expect(screen.getByText('Drop files here').parentElement?.getAttribute('data-slot')).toBe('composer-attachment-drop-hint');
		await fireEvent.drop(screen.getByRole('button', { name: 'Add to prompt' }), {
			dataTransfer: transfer,
		});
		expect(screen.getByTestId('composer-attachment-count').textContent).toBe('2');
		expect(screen.queryByText('Drop files here')).toBeNull();
		expect(container.querySelector('[data-slot="composer-attachments"]')?.classList.contains('rounded-lg')).toBe(true);
		expect(container.querySelectorAll('[data-slot="composer-attachment-preview"]')).toHaveLength(2);
	});

	it('keeps the drop overlay while moving between composer descendants', async () => {
		const { container } = render(PromptComposerTestHost);
		const composer = container.querySelector('[data-composer]');
		if (!composer) throw new Error('Missing composer');
		const textarea = screen.getByRole('textbox');
		const transfer = new DataTransfer();
		transfer.items.add(new File(['image'], 'nested.png', { type: 'image/png' }));
		await fireEvent.dragEnter(composer, { dataTransfer: transfer });
		await fireEvent.dragEnter(textarea, { dataTransfer: transfer });
		await fireEvent.dragLeave(textarea, { dataTransfer: transfer });
		expect(screen.getByText('Drop files here')).toBeTruthy();
		await fireEvent.dragLeave(composer, { dataTransfer: transfer });
		expect(screen.queryByText('Drop files here')).toBeNull();
	});

	it('leaves text drags native without showing an attachment overlay', async () => {
		render(PromptComposerTestHost);
		const transfer = new DataTransfer();
		transfer.setData('text/plain', 'Synthetic dragged text');
		const event = new DragEvent('dragover', {
			bubbles: true,
			cancelable: true,
		});
		Object.defineProperty(event, 'dataTransfer', { value: transfer });
		await fireEvent(screen.getByRole('textbox'), event);
		expect(event.defaultPrevented).toBe(false);
		expect(screen.queryByText('Drop files here')).toBeNull();
	});

	it('clears drag feedback on chat switch without remounting or moving the composer', async () => {
		const { container, rerender } = render(PromptComposerTestHost, { selectedChatId: 'drop-a' });
		const composer = container.querySelector('[data-composer]');
		if (!composer) throw new Error('Missing composer');
		const transfer = new DataTransfer();
		transfer.items.add(new File(['image'], 'switch.png', { type: 'image/png' }));
		await fireEvent.dragEnter(composer, { dataTransfer: transfer });
		await fireEvent.dragOver(composer, { dataTransfer: transfer });
		expect(screen.getByText('Drop files here')).toBeTruthy();
		await rerender({ selectedChatId: 'drop-b' });
		expect(container.querySelector('[data-composer]')).toBe(composer);
		expect(screen.queryByText('Drop files here')).toBeNull();
		expect(screen.getByTestId('composer-attachment-count').textContent).toBe('0');
	});

	it('admits picker, paste, and drop attachments when submission requires the queue', async () => {
		const { container } = render(PromptComposerTestHost, {
			selectedChatId: 'chat-queued-attachments',
			selectedStatus: 'running',
			requiresQueuedSubmission: true,
		});
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
		const input = container.querySelector('input[type="file"]') as HTMLInputElement;
		const pasted = new DataTransfer();
		pasted.items.add(new File(['pasted'], 'pasted.png', { type: 'image/png' }));
		const dropped = new DataTransfer();
		dropped.items.add(new File(['dropped'], 'dropped.png', { type: 'image/png' }));

		expect(input.disabled).toBe(false);
		expect(screen.getByRole('button', { name: 'Queue message' })).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: 'Add to prompt' }));
		const attachmentAction = screen.getByRole('menuitem', { name: /Add image/ });
		expect(attachmentAction.hasAttribute('data-disabled')).toBe(false);

		await fireEvent.paste(textarea, { clipboardData: pasted });
		const dropTarget = textarea.closest('[role="region"]');
		if (!dropTarget) throw new Error('Missing composer drop target');
		await fireEvent.drop(dropTarget, { dataTransfer: dropped });

		expect(screen.getByTestId('composer-attachment-count').textContent).toBe('2');
		expect(screen.queryAllByTestId('notification')).toHaveLength(0);
	});

	it('queues existing images through click and Enter after the chat enters queue mode', async () => {
		const onsubmit = vi.fn();
		const { rerender } = render(PromptComposerTestHost, {
			selectedChatId: 'chat-queue-transition',
			selectedStatus: 'running',
			requiresQueuedSubmission: false,
			onsubmit,
		});
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
		const image = new File(['image'], 'retained.png', { type: 'image/png' });
		const transfer = new DataTransfer();
		transfer.items.add(image);

		await fireEvent.paste(textarea, { clipboardData: transfer });
		expect(screen.getByTestId('composer-attachment-count').textContent).toBe('1');

		await rerender({ requiresQueuedSubmission: true });
		const queueButton = screen.getByRole('button', { name: 'Queue message' }) as HTMLButtonElement;
		expect(queueButton.disabled).toBe(false);
		await fireEvent.click(queueButton);
		await fireEvent.keyDown(textarea, { key: 'Enter' });
		expect(onsubmit).toHaveBeenCalledTimes(2);
		expect(screen.getByTestId('composer-attachment-count').textContent).toBe('1');
	});

	it('retries app-shell focus requests after the selected chat becomes enabled', async () => {
		const outsideButton = document.createElement('button');
		outsideButton.dataset.testid = 'outside-focus';
		outsideButton.textContent = 'Outside focus';
		document.body.append(outsideButton);

		const { rerender } = render(PromptComposerTestHost, {
			selectedChatId: 'chat-1',
			selectedStatus: 'draft',
			directAdmissionPending: true,
			focusRequestToken: 0,
		});
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;

		outsideButton.focus();
		expect(document.activeElement).toBe(outsideButton);

		await rerender({
			selectedChatId: 'chat-1',
			selectedStatus: 'draft',
			directAdmissionPending: true,
			focusRequestToken: 1,
		});
		await nextAnimationFrame();

		expect(textarea.disabled).toBe(true);
		expect(document.activeElement).toBe(outsideButton);

		await rerender({
			selectedChatId: 'chat-1',
			selectedStatus: 'draft',
			directAdmissionPending: false,
			focusRequestToken: 1,
		});
		await expectComposerFocus(textarea);
	});

	it('retries a visible focus request until focus actually lands', async () => {
		const { rerender } = render(PromptComposerTestHost, {
			selectedChatId: 'chat-focus-retry',
			focusRequestToken: 0,
		});
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
		await expectComposerFocus(textarea);

		const outsideButton = document.createElement('button');
		outsideButton.dataset.testid = 'outside-focus';
		document.body.append(outsideButton);
		outsideButton.focus();
		const nativeFocus = textarea.focus.bind(textarea);
		const focus = vi.spyOn(textarea, 'focus');
		focus.mockImplementationOnce(() => undefined);
		focus.mockImplementation(() => nativeFocus());

		await rerender({
			selectedChatId: 'chat-focus-retry',
			focusRequestToken: 1,
		});
		await waitFor(() => expect(document.activeElement).toBe(textarea));

		expect(focus.mock.calls.length).toBeGreaterThanOrEqual(2);
	});

	it('cancels focus retries when the user starts another interaction', async () => {
		const { rerender } = render(PromptComposerTestHost, {
			selectedChatId: 'chat-focus-cancel',
			focusRequestToken: 0,
		});
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
		await expectComposerFocus(textarea);

		const outsideButton = document.createElement('button');
		outsideButton.dataset.testid = 'outside-focus';
		document.body.append(outsideButton);
		outsideButton.focus();
		const focus = vi.spyOn(textarea, 'focus').mockImplementation(() => undefined);

		await rerender({
			selectedChatId: 'chat-focus-cancel',
			focusRequestToken: 1,
		});
		await nextAnimationFrame();
		await fireEvent.pointerDown(outsideButton);
		const callsAfterCancellation = focus.mock.calls.length;
		await nextAnimationFrame();
		await nextAnimationFrame();

		expect(focus).toHaveBeenCalled();
		expect(focus).toHaveBeenCalledTimes(callsAfterCancellation);
		expect(document.activeElement).toBe(outsideButton);
	});

	it('keeps focused input editable while composer status bar props refresh', async () => {
		const { rerender } = render(PromptComposerTestHost, {
			selectedChatId: 'chat-1',
			selectedStatus: 'running',
			showProjectTargets: true,
			gitSummary: quickSummary(),
			gitRefreshing: false,
		});
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;

		await expectComposerFocus(textarea);
		await fireEvent.input(textarea, { target: { value: 'first' } });
		expect(textarea.value).toBe('first');

		await rerender({
			selectedChatId: 'chat-1',
			selectedStatus: 'running',
			showProjectTargets: true,
			gitSummary: quickSummary({ branch: 'refreshing' }),
			gitRefreshing: true,
		});
		await expectComposerFocus(textarea);
		await fireEvent.input(textarea, { target: { value: 'first second' } });

		expect(textarea.value).toBe('first second');
	});

	it('keeps the Agents picker and search mounted before Commit and Stop across turns', async () => {
		const subagents = [
			{ id: 'review', name: 'Reviewer', status: 'completed', statusLabel: 'Completed' },
		] as const;
		const { rerender } = render(PromptComposerTestHost, { subagents });
		const tray = screen.getByRole('status');
		const buttons = () => within(tray).getAllByRole('button');
		const agents = within(tray).getByRole('button', { name: 'Agents' });
		expect(buttons()).toEqual([agents]);
		expect(agents.parentElement?.classList.contains('ml-auto')).toBe(true);
		await fireEvent.click(agents);
		const search = await screen.findByRole<HTMLInputElement>('combobox', { name: 'Search agents' });
		await fireEvent.input(search, { target: { value: 'review' } });

		await rerender({ selectedIsProcessing: true });
		const stop = within(tray).getByRole('button', { name: 'Stop' });
		expect(buttons()).toEqual([agents, stop]);
		await rerender({ gitSummary: quickSummary() });
		const commit = within(tray).getByRole('button', { name: /^Commit/ });
		expect(buttons()).toEqual([agents, commit, stop]);
		await rerender({ selectedIsProcessing: false, showProjectTargets: true });
		const folder = within(tray).getByRole('button', { name: /Change project path/ });
		expect(buttons()).toEqual([folder, agents, commit]);
		expect(screen.getByRole('combobox', { name: 'Search agents' })).toBe(search);
		expect(search.value).toBe('review');

		const group = agents.parentElement;
		await rerender({ subagents: [], gitSummary: null });
		expect(buttons()).toEqual([folder]);
		expect(group?.matches(':empty')).toBe(true);
		expect(group?.classList.contains('empty:hidden')).toBe(true);
	});

	it('keeps the composer rounded while status bars underlap it', async () => {
		const { container, rerender } = render(PromptComposerTestHost, {
			selectedChatId: 'chat-1',
			selectedStatus: 'running',
			selectedIsProcessing: true,
		});
		const composer = container.querySelector('[data-composer]');
		const composerShell = container.querySelector('[data-composer-shell]');
		const statusAnchor = container.querySelector('[data-conversation-panel-status-anchor]');
		const processingBar = screen.getByRole('status');

		expect(composer).toBeTruthy();
		expect(composerShell?.className).not.toMatch(/(^|\s)bg-/);
		expect(composer?.className).toContain('rounded-2xl');
		expect(composer?.className).toContain('z-20');
		expect(composer?.className).not.toContain('rounded-t-none');
		expect(processingBar.parentElement?.className).toContain('-mb-[12px]');
		expect(processingBar.parentElement?.className).toContain('z-10');
		expect(processingBar.className).toContain('min-h-[58px]');
		expect(processingBar.classList).toContain('border');
		expect(processingBar.classList).not.toContain('border-b-0');
		expect(processingBar.className).toContain('pb-[18px]');
		expect(statusAnchor?.className).toContain('composer-thinking-active');

		await rerender({
			selectedChatId: 'chat-1',
			selectedStatus: 'running',
			selectedIsProcessing: false,
			showProjectTargets: true,
			gitSummary: quickSummary(),
		});
		const idleBar = screen.getByRole('status');
		expect(idleBar).toBe(processingBar);
		expect(idleBar.getAttribute('data-slot')).toBe('chat-git-status');

		expect(composer?.className).toContain('rounded-2xl');
		expect(composer?.className).not.toContain('rounded-t-none');
		expect(idleBar.parentElement?.className).toContain('-mb-[12px]');
		expect(idleBar.parentElement?.className).toContain('z-10');
		expect(idleBar.className).toContain('min-h-[58px]');
		expect(idleBar.classList).toContain('border');
		expect(idleBar.classList).not.toContain('border-b-0');
		expect(idleBar.className).toContain('pb-[18px]');
		expect(statusAnchor?.className).not.toContain('composer-thinking-active');
	});

	it('always decorates processing and uses the static treatment when motion is reduced', async () => {
		const { container, rerender } = render(PromptComposerTestHost, {
			selectedChatId: 'chat-1',
			selectedStatus: 'running',
			selectedIsProcessing: false,
			reduceMotion: false,
		});
		const frame = container.querySelector('[data-composer]')?.parentElement;
		const statusAnchor = container.querySelector('[data-conversation-panel-status-anchor]');

		expect(frame?.className).not.toContain('composer-thinking-active');
		expect(frame?.className).not.toContain('composer-reduce-motion');
		expect(statusAnchor?.className).not.toContain('composer-thinking-active');
		expect(statusAnchor?.className).not.toContain('composer-reduce-motion');

		await rerender({
			selectedChatId: 'chat-1',
			selectedStatus: 'running',
			selectedIsProcessing: true,
			reduceMotion: false,
		});
		expect(frame?.className).toContain('composer-thinking-active');
		expect(frame?.className).not.toContain('composer-reduce-motion');
		expect(statusAnchor?.className).toContain('composer-thinking-active');
		expect(statusAnchor?.className).not.toContain('composer-reduce-motion');

		await rerender({
			selectedChatId: 'chat-1',
			selectedStatus: 'running',
			selectedIsProcessing: true,
			reduceMotion: true,
		});
		expect(frame?.className).toContain('composer-thinking-active');
		expect(frame?.className).toContain('composer-reduce-motion');
		expect(statusAnchor?.className).toContain('composer-thinking-active');
		expect(statusAnchor?.className).toContain('composer-reduce-motion');
	});

	it('shows quick commit before stop while the selected chat is processing', async () => {
		const onAbort = vi.fn();
		const onCommit = vi.fn();
		render(PromptComposerTestHost, {
			selectedChatId: 'chat-1',
			selectedStatus: 'running',
			selectedIsProcessing: true,
			gitSummary: quickSummary({ diffStats: { additions: 3, deletions: 1 } }),
			onAbort,
			onCommit,
		});

		const commitButton = screen.getByRole('button', { name: /^Commit/ });
		const stopButton = screen.getByRole('button', { name: 'Stop' });

		expect(
			commitButton.compareDocumentPosition(stopButton) & Node.DOCUMENT_POSITION_FOLLOWING,
		).toBeTruthy();
		expect(commitButton.textContent).toContain('+3');
		expect(commitButton.textContent).toContain('/');
		expect(commitButton.textContent).toContain('-1');
		expect(within(commitButton).getByText('Commit').className).toContain('sr-only');
		expect(screen.getByText('+3').className).toContain('text-git-added');
		expect(screen.getByText('-1').className).toContain('text-git-deleted');

		await fireEvent.click(commitButton);

		expect(onCommit).toHaveBeenCalledOnce();
		expect(onAbort).not.toHaveBeenCalled();
	});

	it('keeps the shared clean Git button before Stop while processing', () => {
		render(PromptComposerTestHost, {
			selectedChatId: 'chat-1',
			selectedStatus: 'running',
			selectedIsProcessing: true,
			gitSummary: quickSummary({
				hasChanges: false,
				hasUntracked: false,
				diffStats: { additions: 0, deletions: 0 },
			}),
			onCommit: vi.fn(),
		});

		expect(screen.getByRole('button', { name: /^Commit/ }).className).toContain('text-muted-foreground');
		expect(screen.getByRole('button', { name: 'Stop' })).toBeTruthy();
	});

	it('defers focus while hidden and focuses once the composer becomes visible', async () => {
		const outsideButton = document.createElement('button');
		outsideButton.dataset.testid = 'outside-focus';
		document.body.append(outsideButton);
		outsideButton.focus();

		const { rerender } = render(PromptComposerTestHost, {
			selectedChatId: 'chat-1',
			selectedStatus: 'running',
			isVisible: false,
			focusRequestToken: 1,
		});
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;

		await nextAnimationFrame();
		await nextAnimationFrame();
		expect(document.activeElement).not.toBe(textarea);

		await rerender({
			selectedChatId: 'chat-1',
			selectedStatus: 'running',
			isVisible: true,
			focusRequestToken: 1,
		});
		await expectComposerFocus(textarea);
	});

	it('keeps input editable when a focus request arrives while already focused', async () => {
		const { rerender } = render(PromptComposerTestHost, {
			selectedChatId: 'chat-1',
			selectedStatus: 'running',
			focusRequestToken: 0,
		});
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;

		await expectComposerFocus(textarea);
		await fireEvent.input(textarea, { target: { value: 'before refocus' } });

		await rerender({
			selectedChatId: 'chat-1',
			selectedStatus: 'running',
			focusRequestToken: 1,
		});
		await expectComposerFocus(textarea);
		await fireEvent.input(textarea, { target: { value: 'after refocus' } });

		expect(textarea.value).toBe('after refocus');
	});

	it('shows recent model selections in the active chat composer selector', async () => {
		render(PromptComposerTestHost, {
			selectedChatId: 'chat-1',
			selectedStatus: 'running',
			selectableAgents: ['claude', 'codex'],
			recentAgentSettings: [
				{
					agentId: 'claude',
					model: 'opus',
					apiProviderId: null,
					modelEndpointId: null,
					modelProtocol: null,
				},
				{
					agentId: 'codex',
					model: 'gpt-5',
					apiProviderId: null,
					modelEndpointId: null,
					modelProtocol: null,
				},
			],
		});

		await fireEvent.click(screen.getByRole('button', { name: 'Claude Opus' }));

		expect(await screen.findByText('Recent models')).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Codex · OpenAI OAuth · GPT-5' })).toBeTruthy();
	});

	it('keeps the current literal owner selectable beside AI destinations but excludes incoming literal choices', async () => {
		const catalog = conversationalCatalog();
		const metadata = catalog.forExecutor(remoteExecutor.id).getAgent('claude')!;
		catalog.agentMetadata = {
			claude: { ...metadata, executionPolicy: 'literal' },
			codex: { ...metadata, id: 'codex', label: 'Codex', defaultModel: 'gpt-5' },
		};
		catalog.agentModels = {
			claude: [{ value: 'opus', label: 'Opus' }],
			codex: [{ value: 'gpt-5', label: 'GPT-5' }],
		};
		const view = render(PromptComposerTestHost, {
			catalog, selectedChatId: 'chat-1', selectedAgentId: 'claude', selectedStatus: 'running',
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Claude Opus' }));
		expect(await screen.findByRole('button', { name: 'Codex' })).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Claude' })).toBeTruthy();
		await view.rerender({ selectedAgentId: 'codex' });
		await waitFor(() => expect(screen.queryByRole('button', { name: 'Claude' })).toBeNull());
	});

	it('hides direct agents and direct recents in a non-direct chat when disabled', async () => {
		render(PromptComposerTestHost, {
			selectedChatId: 'chat-1',
			selectedAgentId: 'claude',
			selectedStatus: 'running',
			selectableAgents: [
				'direct-openai-compatible',
				'direct-openai-responses-compatible',
				'direct-anthropic-compatible',
				'claude',
				'codex',
			],
			recentAgentSettings: [
				{
					agentId: 'direct-openai-compatible',
					model: 'chat-model',
					apiProviderId: null,
					modelEndpointId: null,
					modelProtocol: null,
				},
				{
					agentId: 'codex',
					model: 'gpt-5',
					apiProviderId: null,
					modelEndpointId: null,
					modelProtocol: null,
				},
			],
		});

		await fireEvent.click(screen.getByRole('button', { name: 'Claude Opus' }));

		expect(
			document.querySelector('[data-slot="model-selector-agent-group"][data-group="direct"]'),
		).toBeNull();
		await fireEvent.click(await screen.findByRole('button', { name: 'Recents' }));
		expect(screen.queryByText('Direct (Chat Completions) · Chat Model')).toBeNull();
		expect(screen.getByRole('button', { name: 'Codex · OpenAI OAuth · GPT-5' })).toBeTruthy();
	});

	it('shows direct agents in a non-direct chat when enabled', async () => {
		render(PromptComposerTestHost, {
			selectedChatId: 'chat-1',
			selectedAgentId: 'claude',
			selectedStatus: 'running',
			allowDirectChats: true,
			selectableAgents: [
				'direct-openai-compatible',
				'direct-openai-responses-compatible',
				'direct-anthropic-compatible',
				'claude',
				'codex',
			],
		});

		await fireEvent.click(screen.getByRole('button', { name: 'Claude Opus' }));

		const groupHeaders = Array.from(
			document.querySelectorAll<HTMLElement>('[data-slot="model-selector-agent-group"]'),
		);
		expect(groupHeaders.map((header) => header.textContent?.trim())).toEqual(['Direct', 'Agents']);
	});

	it('keeps existing direct chats unfiltered and follows optimistic ownership changes', async () => {
		const selectableAgents = [
			'direct-openai-compatible',
			'direct-openai-responses-compatible',
			'direct-anthropic-compatible',
			'claude',
			'codex',
		] as const;
		const view = render(PromptComposerTestHost, {
			selectedChatId: 'chat-direct',
			selectedAgentId: 'direct-openai-responses-compatible',
			selectedStatus: 'running',
			selectableAgents: [...selectableAgents],
		});

		await fireEvent.click(
			await screen.findByRole('button', {
				name: /Direct \(Responses\).*Responses Model/,
			}),
		);
		expect(
			document.querySelector('[data-slot="model-selector-agent-group"][data-group="direct"]'),
		).toBeTruthy();

		await view.rerender({
			selectedChatId: 'chat-direct',
			selectedAgentId: 'claude',
			selectedStatus: 'running',
			selectableAgents: [...selectableAgents],
		});
		await waitFor(() => {
			expect(
				document.querySelector('[data-slot="model-selector-agent-group"][data-group="direct"]'),
			).toBeNull();
		});

		await view.rerender({
			selectedChatId: 'chat-direct',
			selectedAgentId: 'direct-openai-responses-compatible',
			selectedStatus: 'running',
			selectableAgents: [...selectableAgents],
		});
		await waitFor(() => {
			expect(
				document.querySelector('[data-slot="model-selector-agent-group"][data-group="direct"]'),
			).toBeTruthy();
		});
	});

	it('hides /fork using the selected chat agent capability', async () => {
		render(PromptComposerTestHost, {
			selectedChatId: 'chat-1',
			selectedAgentId: 'amp',
			selectedStatus: 'running',
		});
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;

		await fireEvent.input(textarea, { target: { value: '/' } });

		expect(await screen.findByText('/compact')).toBeTruthy();
		expect(screen.queryByText('/fork')).toBeNull();
	});

	it('keeps completion project resolution stable across selected chat record updates', async () => {
		const { component, rerender } = render(PromptComposerTestHost, {
			selectedChatId: 'chat-completion-resolution',
			selectedStatus: 'running',
			selectedIsProcessing: false,
		});
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
		await fireEvent.input(textarea, { target: { value: '/' } });
		await waitFor(() => expect(component.getProjectResolutionRequestCount()).toBe(1));

		await rerender({ selectedIsProcessing: true });
		await new Promise((resolve) => setTimeout(resolve, 0));

		expect(component.getProjectResolutionRequestCount()).toBe(1);
	});

	it('offers /in only for an existing chat', async () => {
		const { unmount } = render(PromptComposerTestHost, {
			selectedChatId: 'chat-1',
			selectedStatus: 'running',
		});
		let textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
		await fireEvent.input(textarea, { target: { value: '/in' } });
		expect(await screen.findByText('/in')).toBeTruthy();
		unmount();

		render(PromptComposerTestHost, {
			selectedChatId: 'chat-draft',
			selectedStatus: 'draft',
		});
		textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
		await fireEvent.input(textarea, { target: { value: '/in' } });
		expect(screen.queryByText('/in')).toBeNull();
	});

	it('expands /s for review and sends only on a second explicit submit', async () => {
		vi.mocked(snippetsApi.expandSnippet).mockResolvedValueOnce({
			success: true,
			source: 'snippet',
			sourceId: 'snippet-review',
			sourceUpdatedAt: '2026-01-01T00:00:00.000Z',
			shortName: 'review',
			contextExecutorId: 'local',
			contextProjectPath: '/workspace/project',
			expandedText: 'Review the API in /workspace/project',
		});
		const onsubmit = vi.fn();
		const { container } = render(PromptComposerTestHost, {
			selectedChatId: 'chat-snippet-review',
			selectedStatus: 'running',
			onsubmit,
		});
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
		const attachment = new File(['review notes'], 'notes.pdf', { type: 'application/pdf' });
		await fireEvent.change(container.querySelector('input[type="file"]') as HTMLInputElement, {
			target: { files: [attachment] },
		});
		expect(screen.getByText('notes.pdf')).toBeTruthy();
		await fireEvent.input(textarea, { target: { value: '/s review the API' } });

		await fireEvent.keyDown(textarea, { key: 'Enter' });

		await waitFor(() => expect(textarea.value).toBe('Review the API in /workspace/project'));
		expect(screen.getByText('notes.pdf')).toBeTruthy();
		expect(onsubmit).not.toHaveBeenCalled();
		expect(snippetsApi.expandSnippet).toHaveBeenCalledWith(
			{
				shortName: 'review',
				arguments: { type: 'value', value: 'the API' },
				context: { type: 'chat', chatId: 'chat-snippet-review' },
			},
			expect.objectContaining({ signal: expect.any(AbortSignal) }),
		);

		await fireEvent.click(screen.getByRole('button', { name: 'Send message' }));
		expect(onsubmit).toHaveBeenCalledTimes(1);
	});

	it('uses a new-chat expansion context for a local draft', async () => {
		vi.mocked(snippetsApi.expandSnippet).mockResolvedValueOnce({
			success: true,
			source: 'snippet',
			sourceId: 'snippet-review',
			sourceUpdatedAt: '2026-01-01T00:00:00.000Z',
			shortName: 'review',
			contextExecutorId: 'local',
			contextProjectPath: '/workspace/project',
			expandedText: 'draft expansion',
		});
		render(PromptComposerTestHost, {
			selectedChatId: '1787471053739199',
			selectedStatus: 'draft',
		});
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
		await fireEvent.input(textarea, { target: { value: '/s review' } });

		await fireEvent.keyDown(textarea, { key: 'Enter' });

		await waitFor(() => expect(textarea.value).toBe('draft expansion'));
		expect(snippetsApi.expandSnippet).toHaveBeenCalledWith(
			{
				shortName: 'review',
				arguments: { type: 'default' },
				context: {
					type: 'new-chat',
					executorId: 'local',
					chatId: '1787471053739199',
					projectPath: '/workspace/project',
				},
			},
			expect.objectContaining({ signal: expect.any(AbortSignal) }),
		);
	});

	it('distinguishes omitted slash arguments from an explicit empty value', async () => {
		vi.mocked(snippetsApi.expandSnippet).mockResolvedValue({
			success: true,
			source: 'snippet',
			sourceId: 'snippet-review',
			sourceUpdatedAt: '2026-01-01T00:00:00.000Z',
			shortName: 'review',
			contextExecutorId: 'local',
			contextProjectPath: '/workspace/project',
			expandedText: 'expanded',
		});
		render(PromptComposerTestHost, {
			selectedChatId: 'chat-snippet-default',
			selectedStatus: 'running',
		});
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;

		await fireEvent.input(textarea, { target: { value: '/s review' } });
		await fireEvent.keyDown(textarea, { key: 'Enter' });
		await waitFor(() => expect(textarea.value).toBe('expanded'));
		await fireEvent.input(textarea, { target: { value: '/s review ' } });
		await fireEvent.keyDown(textarea, { key: 'Enter' });
		await waitFor(() => expect(textarea.value).toBe('expanded'));

		expect(snippetsApi.expandSnippet).toHaveBeenNthCalledWith(
			1,
			{
				shortName: 'review',
				arguments: { type: 'default' },
				context: { type: 'chat', chatId: 'chat-snippet-default' },
			},
			expect.objectContaining({ signal: expect.any(AbortSignal) }),
		);
		expect(snippetsApi.expandSnippet).toHaveBeenNthCalledWith(
			2,
			{
				shortName: 'review',
				arguments: { type: 'value', value: '' },
				context: { type: 'chat', chatId: 'chat-snippet-default' },
			},
			expect.objectContaining({ signal: expect.any(AbortSignal) }),
		);
	});

	it('keeps submission controls gated during expansion and Escape preserves the invocation', async () => {
		const pending = Promise.withResolvers<Awaited<ReturnType<typeof snippetsApi.expandSnippet>>>();
		vi.mocked(snippetsApi.expandSnippet).mockReturnValueOnce(pending.promise);
		const onsubmit = vi.fn();
		const onSteerPreferredSubmit = vi.fn();
		render(PromptComposerTestHost, {
			selectedChatId: 'chat-snippet-cancel',
			selectedStatus: 'running',
			onsubmit,
			onSteerPreferredSubmit,
		});
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
		await fireEvent.input(textarea, { target: { value: '/snippet review cancellable' } });
		const send = screen.getByRole('button', { name: 'Send message' });
		send.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true }));
		expect(document.activeElement).toBe(textarea);

		const pendingSend = await screen.findByRole('button', { name: 'Expanding snippet' });
		expect(textarea.readOnly).toBe(false);
		expect(textarea.getAttribute('aria-busy')).toBe('true');
		expect((pendingSend as HTMLButtonElement).disabled).toBe(true);
		expect(
			(screen.getByRole('button', { name: 'Add to prompt' }) as HTMLButtonElement).disabled,
		).toBe(true);
		const pendingEnter = new KeyboardEvent('keydown', {
			key: 'Enter',
			bubbles: true,
			cancelable: true,
		});
		textarea.dispatchEvent(pendingEnter);
		expect(pendingEnter.defaultPrevented).toBe(true);
		await fireEvent.click(pendingSend);
		await fireEvent.keyDown(textarea, { key: 'Enter', ctrlKey: true });
		expect(onSteerPreferredSubmit).not.toHaveBeenCalled();
		expect(snippetsApi.expandSnippet).toHaveBeenCalledOnce();

		await fireEvent.keyDown(textarea, { key: 'Escape' });
		expect(textarea.value).toBe('/snippet review cancellable');
		expect(textarea.readOnly).toBe(false);
		expect(onsubmit).not.toHaveBeenCalled();

		pending.resolve({
			success: true,
			source: 'snippet',
			sourceId: 'snippet-review',
			sourceUpdatedAt: '2026-01-01T00:00:00.000Z',
			shortName: 'review',
			contextExecutorId: 'local',
			contextProjectPath: '/workspace/project',
			expandedText: 'must not apply',
		});
		await pending.promise;
		await new Promise((resolve) => setTimeout(resolve, 0));
		expect(textarea.value).toBe('/snippet review cancellable');
	});

	it('does not trigger project resolution during snippet expansion or local fast-path insertion', async () => {
		const fetchProjectResolution = vi.fn(async (target: ProjectTarget) => ({
			target,
			resolution: { kind: 'available' as const, effectiveProjectKey: target.projectPath },
		}));
		vi.mocked(snippetsApi.expandSnippet).mockResolvedValueOnce({
			success: true,
			source: 'snippet',
			sourceId: 'snippet-review',
			sourceUpdatedAt: '2026-01-01T00:00:00.000Z',
			shortName: 'review',
			contextExecutorId: 'local',
			contextProjectPath: '/workspace/project',
			expandedText: 'Server expanded /workspace/project',
		});
		render(PromptComposerTestHost, {
			selectedChatId: 'chat-no-project-resolve-on-snippet',
			selectedStatus: 'running',
			fetchProjectResolution,
		});
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
		await fireEvent.input(textarea, { target: { value: '/snippet review fallback' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Send message' }));

		await waitFor(() => expect(textarea.value).toBe('Server expanded /workspace/project'));
		expect(snippetsApi.expandSnippet).toHaveBeenCalledOnce();
		expect(fetchProjectResolution).not.toHaveBeenCalled();
	});

	it('expands eligible palette and slash snippets locally without server calls', async () => {
		const fetchProjectResolution = vi.fn(async (target: ProjectTarget) => ({
			target,
			resolution: { kind: 'available' as const, effectiveProjectKey: target.projectPath },
		}));
		render(PromptComposerTestHost, {
			selectedChatId: 'chat-local-fast-path',
			selectedStatus: 'running',
			snippetTemplate: 'Review {{arguments}} for {{chat_id}}',
			snippetDefaultArguments: 'defaults',
			fetchProjectResolution,
		});
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
		await inputAtCaret(textarea, 'Before ;;review after', 'Before ;;review'.length);
		await fireEvent.click(await screen.findByRole('option', { name: /^review\b/ }));
		await fireEvent.keyDown(await screen.findByRole('textbox', { name: 'Arguments' }), {
			key: 'Enter',
		});

		await waitFor(() =>
			expect(textarea.value).toBe('Before Review defaults for chat-local-fast-path after'),
		);
		await fireEvent.input(textarea, { target: { value: '/s review custom' } });
		await fireEvent.keyDown(textarea, { key: 'Enter' });

		await waitFor(() =>
			expect(textarea.value).toBe('Review custom for chat-local-fast-path'),
		);
		expect(snippetsApi.expandSnippet).not.toHaveBeenCalled();
		expect(fetchProjectResolution).not.toHaveBeenCalled();
	});

	it('lets another composer control cancel a pending expansion with Escape', async () => {
		const pending = Promise.withResolvers<Awaited<ReturnType<typeof snippetsApi.expandSnippet>>>();
		vi.mocked(snippetsApi.expandSnippet).mockReturnValueOnce(pending.promise);
		const onsubmit = vi.fn();
		render(PromptComposerTestHost, {
			selectedChatId: 'chat-snippet-control-cancel',
			selectedStatus: 'running',
			onsubmit,
		});
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
		await fireEvent.input(textarea, { target: { value: '/snippet review cancellable' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Send message' }));
		await screen.findByRole('button', { name: 'Expanding snippet' });

		const permissionButton = screen.getByRole('button', { name: 'Permission mode: Default' });
		expect(permissionButton).toBeTruthy();
		if (!permissionButton) throw new Error('Missing permission control');
		permissionButton.focus();
		await fireEvent.keyDown(permissionButton, { key: 'Escape' });

		expect(textarea.value).toBe('/snippet review cancellable');
		expect(textarea.readOnly).toBe(false);
		expect(onsubmit).not.toHaveBeenCalled();
		pending.resolve({
			success: true,
			source: 'snippet',
			sourceId: 'snippet-review',
			sourceUpdatedAt: '2026-01-01T00:00:00.000Z',
			shortName: 'review',
			contextExecutorId: 'local',
			contextProjectPath: '/workspace/project',
			expandedText: 'must not apply',
		});

		await pending.promise;
		await new Promise((resolve) => setTimeout(resolve, 0));
		expect(textarea.value).toBe('/snippet review cancellable');
	});

	it.each(['conversation', 'literal'] as const)('inserts a menu-selected snippet into a %s draft without sending', async (executionPolicy) => {
		vi.mocked(snippetsApi.expandSnippet).mockResolvedValueOnce({
			success: true,
			source: 'snippet',
			sourceId: 'snippet-review',
			sourceUpdatedAt: '2026-01-01T00:00:00.000Z',
			shortName: 'review',
			contextExecutorId: 'local',
			contextProjectPath: '/workspace/project',
			expandedText: 'EXPANDED',
		});
		const onsubmit = vi.fn();
		render(PromptComposerTestHost, {
			selectedChatId: 'chat-snippet-insert',
			executionPolicy,
			selectedStatus: 'running',
			snippetDefaultArguments: 'the API',
			onsubmit,
		});
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
		await fireEvent.input(textarea, { target: { value: 'Before replace after' } });
		textarea.setSelectionRange(7, 14);
		await fireEvent.click(screen.getByRole('button', { name: 'Add to prompt' }));
		await fireEvent.click(await screen.findByRole('menuitem', { name: /Snippets/ }));
		await screen.findByRole('option', { name: /^review/ });
		expect(Boolean(screen.queryByText('Tip: type ;; while composing to open this palette')))
			.toBe(executionPolicy === 'conversation');
		await fireEvent.click(await screen.findByRole('option', { name: /^review/ }));
		const argumentsInput = (await screen.findByRole('textbox', {
			name: 'Arguments',
		})) as HTMLTextAreaElement;
		expect(argumentsInput.value).toBe('the API');
		await fireEvent.keyDown(argumentsInput, { key: 'Enter' });

		await waitFor(() => expect(textarea.value).toBe('Before EXPANDED after'));
		expect(textarea.selectionStart).toBe('Before EXPANDED'.length);
		expect(onsubmit).not.toHaveBeenCalled();
		expect(snippetsApi.expandSnippet).toHaveBeenCalledWith(
			{
				shortName: 'review',
				arguments: { type: 'value', value: 'the API' },
				context: { type: 'chat', chatId: 'chat-snippet-insert' },
			},
			expect.objectContaining({ signal: expect.any(AbortSignal) }),
		);
	});

	it('keeps focus and accepts user edits while a menu expansion is pending', async () => {
		const pending = Promise.withResolvers<Awaited<ReturnType<typeof snippetsApi.expandSnippet>>>();
		vi.mocked(snippetsApi.expandSnippet).mockReturnValueOnce(pending.promise);
		render(PromptComposerTestHost, {
			selectedChatId: 'chat-snippet-edit-during-expansion',
			selectedStatus: 'running',
			snippetTemplate: 'Expanded {{project_path}}',
		});
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
		await fireEvent.input(textarea, { target: { value: 'Original draft' } });
		textarea.focus();
		await fireEvent.click(screen.getByRole('button', { name: 'Add to prompt' }));
		await fireEvent.click(await screen.findByRole('menuitem', { name: /Snippets/ }));
		const option = await screen.findByRole('option', { name: /^review/ });

		option.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true }));
		expect(document.activeElement).toBe(textarea);
		await screen.findByRole('button', { name: 'Expanding snippet' });
		expect(textarea.readOnly).toBe(false);

		await fireEvent.input(textarea, { target: { value: 'User edit wins' } });
		pending.resolve({
			success: true,
			source: 'snippet',
			sourceId: 'snippet-review',
			sourceUpdatedAt: '2026-01-01T00:00:00.000Z',
			shortName: 'review',
			contextExecutorId: 'local',
			contextProjectPath: '/workspace/project',
			expandedText: 'must not apply',
		});

		await pending.promise;
		await new Promise((resolve) => setTimeout(resolve, 0));
		expect(textarea.value).toBe('User edit wins');
	});

	it('accepts a dropped attachment and cancels a pending menu expansion', async () => {
		const pending = Promise.withResolvers<Awaited<ReturnType<typeof snippetsApi.expandSnippet>>>();
		vi.mocked(snippetsApi.expandSnippet).mockReturnValueOnce(pending.promise);
		render(PromptComposerTestHost, {
			selectedChatId: 'chat-snippet-attachment-during-expansion',
			selectedStatus: 'running',
			snippetTemplate: 'Expanded {{project_path}}',
		});
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
		await fireEvent.input(textarea, { target: { value: 'Original draft' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Add to prompt' }));
		await fireEvent.click(await screen.findByRole('menuitem', { name: /Snippets/ }));
		await fireEvent.click(await screen.findByRole('option', { name: /^review/ }));
		await screen.findByRole('button', { name: 'Expanding snippet' });
		await waitFor(() => expect(snippetsApi.expandSnippet).toHaveBeenCalledOnce());

		const attachment = new File(['image'], 'dropped.png', { type: 'image/png' });
		const transfer = new DataTransfer();
		transfer.items.add(attachment);
		const dropTarget = textarea.closest('[role="region"]');
		if (!dropTarget) throw new Error('Missing composer drop target');
		await fireEvent.drop(dropTarget, { dataTransfer: transfer });

		expect(screen.getByTestId('composer-attachment-count').textContent).toBe('1');
		const expansionOptions = vi.mocked(snippetsApi.expandSnippet).mock.calls[0]?.[1];
		expect(expansionOptions?.signal?.aborted).toBe(true);
		pending.resolve({
			success: true,
			source: 'snippet',
			sourceId: 'snippet-review',
			sourceUpdatedAt: '2026-01-01T00:00:00.000Z',
			shortName: 'review',
			contextExecutorId: 'local',
			contextProjectPath: '/workspace/project',
			expandedText: 'must not apply',
		});

		await pending.promise;
		await new Promise((resolve) => setTimeout(resolve, 0));
		expect(textarea.value).toBe('Original draft');
	});

	it('opens from an inline trigger and replaces only the captured span', async () => {
		vi.mocked(snippetsApi.expandSnippet).mockResolvedValueOnce({
			success: true,
			source: 'snippet',
			sourceId: 'snippet-review',
			sourceUpdatedAt: '2026-01-01T00:00:00.000Z',
			shortName: 'review',
			contextExecutorId: 'local',
			contextProjectPath: '/workspace/project',
			expandedText: 'EXPANDED',
		});
		render(PromptComposerTestHost, {
			selectedChatId: 'chat-inline-snippet',
			selectedStatus: 'running',
			snippetTemplate: 'Expanded {{project_path}}',
		});
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
		const source = 'Before ;;review after';
		const triggerEnd = 'Before ;;review'.length;

		await inputAtCaret(textarea, source, triggerEnd);
		const search = (await screen.findByRole('combobox', {
			name: 'Search snippets',
		})) as HTMLInputElement;
		expect(search.value).toBe('review');
		await fireEvent.click(screen.getByRole('option', { name: /^review\b/ }));

		await waitFor(() => expect(textarea.value).toBe('Before EXPANDED after'));
		expect(textarea.selectionStart).toBe('Before EXPANDED'.length);
		expect(snippetsApi.expandSnippet).toHaveBeenCalledWith(
			{
				shortName: 'review',
				arguments: { type: 'value', value: '' },
				context: { type: 'chat', chatId: 'chat-inline-snippet' },
			},
			expect.objectContaining({ signal: expect.any(AbortSignal) }),
		);
	});

	it('inserts a named preamble from the palette locally without collecting snippet arguments', async () => {
		render(PromptComposerTestHost, {
			selectedChatId: 'chat-preamble-snippet',
			selectedStatus: 'running',
			preambleSnapshot: {
				revision: 1,
				preambles: [
					{
						id: '00000000-0000-4000-8000-000000000001',
						enabled: false,
						title: 'Manual',
						snippetShortName: 'manual',
						content: 'Literal {{arguments}} for {{chat_id}}',
						scope: { type: 'global' },
						agentIds: [],
						tagFilter: { mode: 'any', tags: [] },
						createdAt: '2026-01-01T00:00:00.000Z',
						updatedAt: '2026-01-01T00:00:00.000Z',
					},
				],
			},
		});
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
		await inputAtCaret(textarea, 'Before ;;manual after', 'Before ;;manual'.length);
		const option = await screen.findByRole('option', { name: /^manual\b/ });
		expect(option.textContent).toContain('preamble');
		await fireEvent.click(option);

		await waitFor(() =>
			expect(textarea.value).toBe('Before Literal {{arguments}} for chat-preamble-snippet after'),
		);
		expect(screen.queryByRole('textbox', { name: 'Arguments' })).toBeNull();
		expect(snippetsApi.expandSnippet).not.toHaveBeenCalled();
	});

	it('honors the configured trigger without interrupting IME composition', async () => {
		render(PromptComposerTestHost, {
			selectedChatId: 'chat-custom-snippet-trigger',
			selectedStatus: 'running',
			snippetTrigger: '!!',
		});
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;

		await inputAtCaret(textarea, ';;', 2);
		expect(screen.queryByRole('dialog', { name: 'Insert Snippet' })).toBeNull();

		await inputAtCaret(textarea, '!!', 2, { isComposing: true });
		expect(screen.queryByRole('dialog', { name: 'Insert Snippet' })).toBeNull();

		await inputAtCaret(textarea, '!!', 2);
		expect(await screen.findByRole('dialog', { name: 'Insert Snippet' })).toBeTruthy();
	});

	it('suppresses a dismissed trigger until that occurrence is removed', async () => {
		render(PromptComposerTestHost, {
			selectedChatId: 'chat-dismissed-snippet-trigger',
			selectedStatus: 'running',
		});
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
		await inputAtCaret(textarea, ';;', 2);

		await fireEvent.keyDown(await screen.findByRole('dialog', { name: 'Insert Snippet' }), {
			key: 'Escape',
		});
		await waitFor(() =>
			expect(screen.queryByRole('dialog', { name: 'Insert Snippet' })).toBeNull(),
		);
		expect(textarea.value).toBe(';;');

		await inputAtCaret(textarea, ';;r', 3);
		expect(screen.queryByRole('dialog', { name: 'Insert Snippet' })).toBeNull();
		await inputAtCaret(textarea, ';;review ', 9);
		await inputAtCaret(textarea, ';;review', 8);
		await inputAtCaret(textarea, ';;', 2);
		expect(screen.queryByRole('dialog', { name: 'Insert Snippet' })).toBeNull();

		await inputAtCaret(textarea, ';', 1);
		await inputAtCaret(textarea, ';;', 2);
		expect(await screen.findByRole('dialog', { name: 'Insert Snippet' })).toBeTruthy();
	});

	it('clears inline-trigger dismissal when the selected chat changes', async () => {
		const { rerender } = render(PromptComposerTestHost, {
			selectedChatId: 'chat-dismissal-one',
			selectedStatus: 'running',
		});
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
		await inputAtCaret(textarea, ';;', 2);
		await fireEvent.keyDown(await screen.findByRole('dialog', { name: 'Insert Snippet' }), {
			key: 'Escape',
		});
		await waitFor(() =>
			expect(screen.queryByRole('dialog', { name: 'Insert Snippet' })).toBeNull(),
		);

		await rerender({
			selectedChatId: 'chat-dismissal-two',
			selectedStatus: 'running',
		});
		await inputAtCaret(textarea, ';;', 2);

		expect(await screen.findByRole('dialog', { name: 'Insert Snippet' })).toBeTruthy();
	});

	it('dismisses the inline chain when argument entry is cancelled', async () => {
		render(PromptComposerTestHost, {
			selectedChatId: 'chat-inline-arguments-cancel',
			selectedStatus: 'running',
		});
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
		await inputAtCaret(textarea, ';;review', 8);
		await fireEvent.click(await screen.findByRole('option', { name: /^review\b/ }));

		const argumentsDialog = await screen.findByRole('dialog', {
			name: 'Arguments for /snippet review',
		});
		await fireEvent.keyDown(argumentsDialog, { key: 'Escape' });
		await waitFor(() =>
			expect(screen.queryByRole('dialog', { name: 'Arguments for /snippet review' })).toBeNull(),
		);

		await inputAtCaret(textarea, ';;reviewx', 9);
		await waitFor(() =>
			expect(screen.queryByRole('dialog', { name: 'Insert Snippet' })).toBeNull(),
		);
	});

	it('retries failed inline arguments against the original trigger span', async () => {
		vi.mocked(snippetsApi.expandSnippet)
			.mockRejectedValueOnce(new Error('server unavailable'))
			.mockResolvedValueOnce({
				success: true,
				source: 'snippet',
				sourceId: 'snippet-review',
				sourceUpdatedAt: '2026-01-01T00:00:00.000Z',
				shortName: 'review',
				contextExecutorId: 'local',
				contextProjectPath: '/workspace/project',
				expandedText: 'EXPANDED',
			});
		render(PromptComposerTestHost, {
			selectedChatId: 'chat-inline-snippet-retry',
			selectedStatus: 'running',
		});
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
		const source = 'Before ;;review after';
		await inputAtCaret(textarea, source, 'Before ;;review'.length);
		await fireEvent.click(await screen.findByRole('option', { name: /^review\b/ }));
		await fireEvent.input(await screen.findByRole('textbox', { name: 'Arguments' }), {
			target: { value: 'the API' },
		});
		await fireEvent.keyDown(screen.getByRole('textbox', { name: 'Arguments' }), {
			key: 'Enter',
		});

		await screen.findByText('Snippet expansion failed: server unavailable');
		const retryInput = await screen.findByRole('textbox', { name: 'Arguments' });
		await fireEvent.keyDown(retryInput, { key: 'Enter' });

		await waitFor(() => expect(textarea.value).toBe('Before EXPANDED after'));
		expect(snippetsApi.expandSnippet).toHaveBeenCalledTimes(2);
	});

	it('preserves the invocation and reports a failed expansion', async () => {
		vi.mocked(snippetsApi.expandSnippet).mockRejectedValueOnce(new Error('server unavailable'));
		render(PromptComposerTestHost, {
			selectedChatId: 'chat-snippet-error',
			selectedStatus: 'running',
		});
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
		await fireEvent.input(textarea, { target: { value: '/snippet review keep this' } });

		await fireEvent.keyDown(textarea, { key: 'Enter' });

		await screen.findByText('Snippet expansion failed: server unavailable');
		expect(textarea.value).toBe('/snippet review keep this');
		expect(textarea.readOnly).toBe(false);
		expect(screen.getByRole('button', { name: 'Send message' })).toBeTruthy();
	});

	it.each([
		['source', { source: 'preamble' as const, sourceId: 'snippet-review' }],
		['ID', { source: 'snippet' as const, sourceId: 'replacement-review' }],
	])('rejects a menu expansion when the selected snippet %s changed', async (change, identity) => {
		vi.mocked(snippetsApi.expandSnippet).mockResolvedValueOnce({
			success: true,
			...identity,
			sourceUpdatedAt: '2026-01-01T00:00:00.000Z',
			shortName: 'review',
			contextExecutorId: 'local',
			contextProjectPath: '/workspace/project',
			expandedText: 'must not apply',
		});
		render(PromptComposerTestHost, {
			selectedChatId: `chat-snippet-changed-${change}`,
			selectedStatus: 'running',
		});
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
		await fireEvent.input(textarea, { target: { value: 'Keep this draft' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Add to prompt' }));
		await fireEvent.click(await screen.findByRole('menuitem', { name: /Snippets/ }));
		await fireEvent.click(await screen.findByRole('option', { name: /^review/ }));
		const argumentsInput = await screen.findByRole('textbox', { name: 'Arguments' });
		await fireEvent.input(argumentsInput, { target: { value: 'current draft' } });
		await fireEvent.keyDown(argumentsInput, { key: 'Enter' });

		await screen.findByText('That snippet changed. Select it again.');
		await waitFor(() => expect(screen.getByTestId('snippet-load-count').textContent).toBe('2'));
		expect(textarea.value).toBe('Keep this draft');
	});

	it('rejects a menu expansion when the selected snippet was edited in place', async () => {
		vi.mocked(snippetsApi.expandSnippet).mockResolvedValueOnce({
			success: true,
			source: 'snippet',
			sourceId: 'snippet-review',
			sourceUpdatedAt: '2026-01-02T00:00:00.000Z',
			shortName: 'review',
			contextExecutorId: 'local',
			contextProjectPath: '/workspace/project',
			expandedText: 'must not apply',
		});
		render(PromptComposerTestHost, {
			selectedChatId: 'chat-snippet-edited',
			selectedStatus: 'running',
		});
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
		await fireEvent.input(textarea, { target: { value: 'Keep this draft' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Add to prompt' }));
		await fireEvent.click(await screen.findByRole('menuitem', { name: /Snippets/ }));
		await fireEvent.click(await screen.findByRole('option', { name: /^review/ }));
		const argumentsInput = await screen.findByRole('textbox', { name: 'Arguments' });
		await fireEvent.input(argumentsInput, { target: { value: 'current draft' } });
		await fireEvent.keyDown(argumentsInput, { key: 'Enter' });

		await screen.findByText('That snippet changed. Select it again.');
		await waitFor(() => expect(screen.getByTestId('snippet-load-count').textContent).toBe('2'));
		expect(textarea.value).toBe('Keep this draft');
	});

	it('closes argument entry when the initiating chat changes', async () => {
		const { rerender } = render(PromptComposerTestHost, {
			selectedChatId: 'chat-snippet-dialog-one',
			selectedStatus: 'running',
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Add to prompt' }));
		await fireEvent.click(await screen.findByRole('menuitem', { name: /Snippets/ }));
		await fireEvent.click(await screen.findByRole('option', { name: /^review/ }));
		await fireEvent.input(await screen.findByRole('textbox', { name: 'Arguments' }), {
			target: { value: 'old chat arguments' },
		});

		await rerender({
			selectedChatId: 'chat-snippet-dialog-two',
			selectedStatus: 'running',
		});

		await waitFor(() => expect(screen.queryByRole('textbox', { name: 'Arguments' })).toBeNull());
		expect(snippetsApi.expandSnippet).not.toHaveBeenCalled();
	});

	it('explains and blocks palette insertion when the chat has no project path', async () => {
		render(PromptComposerTestHost, {
			selectedChatId: 'chat-snippet-menu-missing-path',
			selectedStatus: 'running',
			projectPath: '   ',
		});
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
		await fireEvent.input(textarea, { target: { value: 'Keep this draft' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Add to prompt' }));
		await fireEvent.click(await screen.findByRole('menuitem', { name: /Snippets/ }));
		await screen.findByText('Set a project path to insert snippets');
		const option = screen.getByRole('option', { name: /^review/ });
		expect(option.getAttribute('aria-disabled')).toBe('true');
		await fireEvent.click(option);

		expect(screen.getByRole('dialog', { name: 'Insert Snippet' })).toBeTruthy();
		expect(snippetsApi.expandSnippet).not.toHaveBeenCalled();
		expect(textarea.value).toBe('Keep this draft');
	});

	it('reopens argument entry with the original text after a request failure', async () => {
		vi.mocked(snippetsApi.expandSnippet).mockRejectedValueOnce(new Error('server unavailable'));
		render(PromptComposerTestHost, {
			selectedChatId: 'chat-snippet-menu-error',
			selectedStatus: 'running',
		});
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
		await fireEvent.input(textarea, { target: { value: 'Keep this draft' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Add to prompt' }));
		await fireEvent.click(await screen.findByRole('menuitem', { name: /Snippets/ }));
		await fireEvent.click(await screen.findByRole('option', { name: /^review/ }));
		const rawArguments = '  retry\nthese arguments  ';
		const argumentsInput = await screen.findByRole('textbox', { name: 'Arguments' });
		await fireEvent.input(argumentsInput, { target: { value: rawArguments } });
		await fireEvent.keyDown(argumentsInput, { key: 'Enter' });

		await screen.findByText('Snippet expansion failed: server unavailable');
		const reopened = (await screen.findByRole('textbox', {
			name: 'Arguments',
		})) as HTMLTextAreaElement;
		expect(reopened.value).toBe(rawArguments);
		expect(textarea.value).toBe('Keep this draft');
	});

	it('rejects a response expanded for an intervening server project path', async () => {
		vi.mocked(snippetsApi.expandSnippet).mockResolvedValueOnce({
			success: true,
			source: 'snippet',
			sourceId: 'snippet-review',
			sourceUpdatedAt: '2026-01-01T00:00:00.000Z',
			shortName: 'review',
			contextExecutorId: 'local',
			contextProjectPath: '/workspace/two',
			expandedText: 'must not apply',
		});
		render(PromptComposerTestHost, {
			selectedChatId: 'chat-snippet-path-reused',
			selectedStatus: 'running',
			projectPath: '/workspace/one',
		});
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
		await fireEvent.input(textarea, { target: { value: 'Keep this draft' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Add to prompt' }));
		await fireEvent.click(await screen.findByRole('menuitem', { name: /Snippets/ }));
		await fireEvent.click(await screen.findByRole('option', { name: /^review/ }));
		const argumentsInput = await screen.findByRole('textbox', { name: 'Arguments' });
		await fireEvent.input(argumentsInput, { target: { value: 'path race' } });
		await fireEvent.keyDown(argumentsInput, { key: 'Enter' });

		await waitFor(() => expect(screen.queryByRole('textbox', { name: 'Arguments' })).toBeNull());
		expect(textarea.value).toBe('Keep this draft');
	});

	it('rejects a slash expansion resolved for another project path', async () => {
		vi.mocked(snippetsApi.expandSnippet).mockResolvedValueOnce({
			success: true,
			source: 'snippet',
			sourceId: 'snippet-review',
			sourceUpdatedAt: '2026-01-01T00:00:00.000Z',
			shortName: 'review',
			contextExecutorId: 'local',
			contextProjectPath: '/workspace/two',
			expandedText: 'must not apply',
		});
		render(PromptComposerTestHost, {
			selectedChatId: 'chat-snippet-response-path',
			selectedStatus: 'running',
			projectPath: '/workspace/one',
		});
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
		await fireEvent.input(textarea, { target: { value: '/snippet review keep this' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Send message' }));

		await waitFor(() => expect(screen.getByRole('button', { name: 'Send message' })).toBeTruthy());
		expect(textarea.value).toBe('/snippet review keep this');
	});

	it.each(['missing', 'request-failed'])(
		'prioritizes executor and distinguishes project (%s) from catalog notices across disconnect and recovery without losing the draft',
		async (failure) => {
			const catalog = conversationalCatalog();
			const remote = catalog.forExecutor(remoteExecutor.id);
			remote.invalidate();
			remote.error = 'Synthetic catalog failure';
			vi.spyOn(remote, 'refreshIfStale').mockResolvedValue();
			vi.spyOn(catalog, 'refreshIfStale').mockResolvedValue();
			let pathAvailable = false;
			const fetchProjectResolution = vi.fn(
				async (target: ProjectTarget): Promise<ProjectResolutionResponse> => {
					if (!pathAvailable && failure === 'request-failed')
						throw new Error('Synthetic project check failure');
					return {
						target,
						resolution: pathAvailable
							? { kind: 'available', effectiveProjectKey: target.projectPath }
							: { kind: 'unavailable', reason: 'not-found' },
					};
				},
			);
			const { component, container } = render(PromptComposerTestHost, {
				selectedStatus: 'draft',
				selectedExecutorId: remoteExecutor.id,
				executors: [localExecutor, remoteExecutor],
				catalog,
				fetchProjectResolution,
			});
			const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
			await fireEvent.input(textarea, { target: { value: '/synthetic-preserved-draft' } });
			await waitFor(() => expect(fetchProjectResolution).toHaveBeenCalledOnce());
			if (failure === 'missing') {
				await screen.findByText('Project folder unavailable');
				expect(screen.queryByText('Synthetic catalog failure')).toBeNull();
			} else {
				await screen.findByText('Synthetic catalog failure');
				expect(screen.queryByText('Project folder unavailable')).toBeNull();
			}
			expect(screen.queryByRole('listbox')).toBeNull();
			component.applyExecutors([localExecutor, { ...remoteExecutor, availability: 'offline' }]);
			await screen.findByText('Worker is unavailable.');
			expect(container.querySelector('[data-project-availability-notice]')).toBeNull();
			expect(screen.queryByText('Synthetic catalog failure')).toBeNull();
			expect(screen.queryByRole('listbox')).toBeNull();
			component.applyExecutors([localExecutor]);
			await screen.findByText("This chat's executor is no longer configured.");
			expect(screen.queryByText('Project folder unavailable')).toBeNull();
			pathAvailable = true;
			component.applyExecutors([localExecutor, remoteExecutor]);
			await waitFor(() => expect(fetchProjectResolution).toHaveBeenCalledTimes(2));
			await screen.findByText('Synthetic catalog failure');
			expect(screen.queryByText('Project folder unavailable')).toBeNull();
			remote.error = null;
			remote.lastValidatedAt = Date.now();
			await waitFor(() => expect(screen.queryByText('Synthetic catalog failure')).toBeNull());
			expect(screen.getByRole('textbox')).toBe(textarea);
			expect(textarea.value).toBe('/synthetic-preserved-draft');
		},
	);

	it.each(['/', '@'])(
		'presents unavailable project recovery actions instead of the %s completion menu',
		async (trigger) => {
			const fetchProjectResolution = vi.fn(async (target: ProjectTarget) => ({
				target,
				resolution: { kind: 'unavailable' as const, reason: 'not-found' as const },
			}));
			const onChooseProjectFolder = vi.fn();
			const { container } = render(PromptComposerTestHost, {
				selectedChatId: 'chat-project-unavailable',
				selectedStatus: 'running',
				chatMaxWidth: 'small',
				fetchProjectResolution,
				onChooseProjectFolder,
			});
			const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
			await fireEvent.input(textarea, { target: { value: trigger } });

			await screen.findByText('Project folder unavailable');
			expect(screen.queryByRole('listbox')).toBeNull();
			const notice = container.querySelector('[data-project-availability-notice]');
			const noticeContent = notice?.querySelector<HTMLElement>('[role="status"]');
			const noticeFrame = notice?.parentElement;
			expect(noticeContent?.className).toContain('mx-auto');
			expect(noticeFrame?.querySelector('[data-composer]')).toBeNull();
			expect(noticeFrame?.className).toContain('w-full');
			expect(noticeFrame?.className).toContain('lg:mx-auto');
			expect(noticeFrame?.className).toContain('lg:max-w-3xl');
			await fireEvent.click(screen.getByRole('button', { name: 'Choose folder' }));
			expect(onChooseProjectFolder).toHaveBeenCalledWith('chat-project-unavailable');
			await fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
			await waitFor(() => expect(fetchProjectResolution).toHaveBeenCalledTimes(2));
		},
	);

	it.each(['@', '/'])('keeps the %s menu hidden during a hung project retry', async trigger => {
		const fetchProjectResolution = vi.fn()
			.mockRejectedValueOnce(new Error('Project check interrupted'))
			.mockImplementation(() => new Promise(() => {}));
		render(PromptComposerTestHost, { fetchProjectResolution });
		await fireEvent.input(screen.getByRole('textbox'), { target: { value: trigger } });
		await screen.findByText('Project check interrupted');
		vi.useFakeTimers();
		try {
			await fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
			const retry = screen.getByRole('button', { name: 'Retrying...' });
			expect(retry).toHaveProperty('disabled', true);
			await fireEvent.input(screen.getByRole('textbox'), { target: { value: trigger + 'a' } });
			await vi.advanceTimersByTimeAsync(2_000);
			expect(screen.queryByRole('listbox')).toBeNull();
			expect(screen.getByText('Project check interrupted')).toBeTruthy();
			await fireEvent.click(retry);
			expect(fetchProjectResolution).toHaveBeenCalledTimes(3);
		} finally {
			vi.useRealTimers();
		}
	});

	it('keeps the durable chat folder action off an unavailable handoff destination', async () => {
		const onChooseProjectFolder = vi.fn();
		const fetchProjectResolution = vi.fn(async (target: ProjectTarget) => ({
			target,
			resolution: { kind: 'unavailable' as const, reason: 'not-found' as const },
		}));
		render(PromptComposerTestHost, {
			projectPath: '/workspace/source',
			executionProjectPath: '/workspace/destination',
			fetchProjectResolution,
			onChooseProjectFolder,
		});
		await fireEvent.input(screen.getByRole('textbox'), { target: { value: '@' } });
		await screen.findByText('Project folder unavailable');
		expect(fetchProjectResolution.mock.calls[0]?.[0]).toMatchObject({
			kind: 'path',
			projectPath: '/workspace/destination',
		});
		expect(screen.queryByRole('button', { name: 'Choose folder' })).toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
		await waitFor(() => expect(fetchProjectResolution).toHaveBeenCalledTimes(2));
		expect(onChooseProjectFolder).not.toHaveBeenCalled();
	});

	it('publishes chat-scoped recovery actions and clears the notice when hidden or destroyed', async () => {
		const fetchProjectResolution = vi.fn(async (target: ProjectTarget) => ({
			target,
			resolution: { kind: 'unavailable' as const, reason: 'not-found' as const },
		}));
		const onAvailabilityNoticeChange =
			vi.fn<(notice: ComposerAvailabilityNoticePresentation | null) => void>();
		const onChooseProjectFolder = vi.fn();
		const props = {
			selectedChatId: 'notice-chat-one',
			fetchProjectResolution,
			onAvailabilityNoticeChange,
			onChooseProjectFolder,
		};
		const rendered = render(PromptComposerTestHost, props);
		await fireEvent.input(screen.getByRole('textbox'), { target: { value: '/' } });
		await screen.findByText('Project folder unavailable');
		const firstNotice = onAvailabilityNoticeChange.mock.lastCall![0]!;
		expect(firstNotice.chatId).toBe('notice-chat-one');

		await rendered.rerender({ ...props, selectedChatId: 'notice-chat-two' });
		const requestsBeforeRetry = fetchProjectResolution.mock.calls.length;
		firstNotice.onRetry();
		expect(fetchProjectResolution).toHaveBeenCalledTimes(requestsBeforeRetry);
		firstNotice.onChooseProjectFolder?.();
		expect(onChooseProjectFolder).toHaveBeenCalledWith('notice-chat-one');

		await fireEvent.input(screen.getByRole('textbox'), { target: { value: '/' } });
		await waitFor(() =>
			expect(onAvailabilityNoticeChange).toHaveBeenLastCalledWith(
				expect.objectContaining({ chatId: 'notice-chat-two' }),
			),
		);
		await rendered.rerender({ ...props, selectedChatId: 'notice-chat-two', isVisible: false });
		expect(onAvailabilityNoticeChange).toHaveBeenLastCalledWith(null);
		await rendered.rerender({ ...props, selectedChatId: 'notice-chat-two', isVisible: true });
		await screen.findByText('Project folder unavailable');
		rendered.unmount();
		expect(onAvailabilityNoticeChange).toHaveBeenLastCalledWith(null);
	});

	it('reports a missing project path instead of swallowing a snippet command', async () => {
		render(PromptComposerTestHost, {
			selectedChatId: 'chat-snippet-missing-path',
			selectedStatus: 'running',
			projectPath: '',
		});
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
		await fireEvent.input(textarea, { target: { value: '/snippet review this' } });

		await fireEvent.keyDown(textarea, { key: 'Enter' });

		await screen.findByText('Snippet expansion failed: Project path is required.');
		expect(snippetsApi.expandSnippet).not.toHaveBeenCalled();
		expect(textarea.value).toBe('/snippet review this');
	});

	it('does not apply an expansion after switching chats', async () => {
		const pending = Promise.withResolvers<Awaited<ReturnType<typeof snippetsApi.expandSnippet>>>();
		vi.mocked(snippetsApi.expandSnippet).mockReturnValueOnce(pending.promise);
		const { rerender } = render(PromptComposerTestHost, {
			selectedChatId: 'chat-snippet-switch-one',
			selectedStatus: 'running',
		});
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
		await fireEvent.input(textarea, { target: { value: '/snippet review old chat' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Send message' }));
		await screen.findByRole('button', { name: 'Expanding snippet' });

		await rerender({
			selectedChatId: 'chat-snippet-switch-two',
			selectedStatus: 'running',
		});
		pending.resolve({
			success: true,
			source: 'snippet',
			sourceId: 'snippet-review',
			sourceUpdatedAt: '2026-01-01T00:00:00.000Z',
			shortName: 'review',
			contextExecutorId: 'local',
			contextProjectPath: '/workspace/project',
			expandedText: 'must not cross chats',
		});

		await pending.promise;
		await new Promise((resolve) => setTimeout(resolve, 0));
		expect(textarea.value).not.toBe('must not cross chats');
	});

	it('does not apply an expansion after the selected chat project path changes', async () => {
		const pending = Promise.withResolvers<Awaited<ReturnType<typeof snippetsApi.expandSnippet>>>();
		vi.mocked(snippetsApi.expandSnippet).mockReturnValueOnce(pending.promise);
		const { rerender } = render(PromptComposerTestHost, {
			selectedChatId: 'chat-snippet-path-change',
			selectedStatus: 'running',
			projectPath: '/workspace/one',
		});
		const textarea = screen.getByRole('textbox') as HTMLTextAreaElement;
		await fireEvent.input(textarea, { target: { value: '/snippet review old path' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Send message' }));
		await screen.findByRole('button', { name: 'Expanding snippet' });

		await rerender({
			selectedChatId: 'chat-snippet-path-change',
			selectedStatus: 'running',
			projectPath: '/workspace/two',
		});
		await waitFor(() => expect(textarea.readOnly).toBe(false));
		pending.resolve({
			success: true,
			source: 'snippet',
			sourceId: 'snippet-review',
			sourceUpdatedAt: '2026-01-01T00:00:00.000Z',
			shortName: 'review',
			contextExecutorId: 'local',
			contextProjectPath: '/workspace/one',
			expandedText: 'must not cross project paths',
		});

		await pending.promise;
		await new Promise((resolve) => setTimeout(resolve, 0));
		expect(textarea.value).toBe('/snippet review old path');
	});
});
