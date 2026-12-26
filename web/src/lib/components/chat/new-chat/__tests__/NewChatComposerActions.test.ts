import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import type { RefinePromptResponse } from '$shared/prompt-refinement';
import { PROMPT_REFINEMENT_DRAFT_MAX_LENGTH } from '$shared/prompt-refinement';
import type { RemoteSettingsSnapshot } from '$shared/settings';
import * as refinementApi from '$lib/api/prompt-refinement';
import * as settingsApi from '$lib/api/settings';
import NewChatFormTestHost from './NewChatFormTestHost.svelte';
import {
	emitLastPromptEditorTextChange,
	resetPromptEditorStub,
} from '$lib/components/prompt-editor/__tests__/PromptEditorStub.svelte';
import {
	installResizeObserverHarness,
	ResizeObserverHarness,
} from '../../../shared/__tests__/resize-observer-harness.js';

vi.mock('$lib/api/chats', () => ({
	validateStart: vi.fn().mockResolvedValue({ valid: true, isGitRepo: false }),
}));

vi.mock('$lib/api/script-permissions', () => ({
	getWorkspaceScriptPolicy: vi.fn(() => new Promise(() => {})),
	getExecutorScriptPolicy: vi.fn(() => new Promise(() => {})),
}));

vi.mock('$lib/api/git', () => ({
	getGitWorktrees: vi.fn(),
}));

vi.mock('$lib/api/settings', () => ({
	getRemoteSettings: vi.fn(),
	updateRemoteSettings: vi.fn(),
}));

vi.mock('$lib/api/prompt-refinement', async (importOriginal) => {
	const actual = await importOriginal<typeof import('$lib/api/prompt-refinement')>();
	return { ...actual, refinePrompt: vi.fn() };
});

vi.mock('$lib/components/prompt-editor/PromptEditor.svelte', async () => ({
	default: (await import('$lib/components/prompt-editor/__tests__/PromptEditorStub.svelte'))
		.default,
}));

interface DeferredRefinement {
	promise: Promise<RefinePromptResponse>;
	resolve: (value: RefinePromptResponse) => void;
}

function deferredRefinement(): DeferredRefinement {
	let resolve!: (value: RefinePromptResponse) => void;
	const promise = new Promise<RefinePromptResponse>((done) => (resolve = done));
	return { promise, resolve };
}

function makeSnapshot(): RemoteSettingsSnapshot {
	return {
		version: 1,
		features: {
			transcriptSearch: { enabled: false },
		},
		ui: {},
		uiEffective: {},
		paths: {
			pinnedProjectPaths: [],
			browseStartPath: '/workspace',
			recentProjectPaths: ['/workspace/project'],
		},
		pinnedChatIds: [],
		recentAgentSettings: [
			{
				agentId: 'claude',
				model: 'opus',
				apiProviderId: null,
				modelEndpointId: null,
				modelProtocol: null,
			},
		],
		executionDefaults: {
			global: {
				permissionMode: 'default',
				thinkingMode: 'none',
				agentSettingsById: {},
			},
			byAgent: {},
		},
		projectBasePath: '/workspace',
		telegram: {
			botTokenAvailable: false,
			botUsername: null,
			botFirstName: null,
			recipientUsername: null,
			recipientDisplayName: null,
			recipientLinked: false,
			pendingLink: false,
			linkUrl: null,
		},
	};
}

async function renderReady(onStartChat = vi.fn()): Promise<{
	container: HTMLElement;
	messageInput: HTMLTextAreaElement;
	onStartChat: ReturnType<typeof vi.fn>;
}> {
	const result = render(NewChatFormTestHost, { props: { onStartChat } });
	await waitFor(() => {
		expect(screen.queryByRole('status', { name: 'Loading chat defaults...' })).toBeNull();
	});
	return {
		container: result.container,
		messageInput: screen.getByPlaceholderText('How can I help you today?'),
		onStartChat,
	};
}

async function settleExpandedDialogOpen(): Promise<void> {
	await new Promise<void>((resolve) => setTimeout(resolve, 10));
}

async function constrainComposerActions(container: HTMLElement): Promise<void> {
	await Promise.resolve();
	const root = container.querySelector<HTMLElement>('[data-composer-toolbar]');
	if (!root) throw new Error('Missing composer toolbar');
	ResizeObserverHarness.emit(root, 190);
	await Promise.resolve();
}

describe('NewChatForm composer actions', () => {
	let restoreResizeObserver: () => void;

	beforeAll(() => {
		restoreResizeObserver = installResizeObserverHarness();
	});
	afterAll(() => restoreResizeObserver());

	beforeEach(() => {
		vi.stubGlobal(
			'matchMedia',
			vi.fn().mockImplementation(() => ({
				matches: false,
				addEventListener: vi.fn(),
				removeEventListener: vi.fn(),
				addListener: vi.fn(),
				removeListener: vi.fn(),
			})),
		);
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValue(makeSnapshot());
	});

	afterEach(() => {
		cleanup();
		localStorage.clear();
		resetPromptEditorStub();
		vi.mocked(refinementApi.refinePrompt).mockReset();
		vi.unstubAllGlobals();
		vi.clearAllMocks();
	});

	it('cancels pending refinement when the selection becomes literal without replacing the draft', async () => {
		const pending = deferredRefinement();
		vi.mocked(refinementApi.refinePrompt).mockReturnValueOnce(pending.promise);
		const { rerender } = render(NewChatFormTestHost);
		await waitFor(() => expect(screen.queryByRole('status', { name: 'Loading chat defaults...' })).toBeNull());
		const input = screen.getByPlaceholderText<HTMLTextAreaElement>('How can I help you today?');
		await fireEvent.input(input, { target: { value: 'Original draft' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Refine prompt' }));
		await waitFor(() => expect(refinementApi.refinePrompt).toHaveBeenCalledOnce());
		await rerender({ executionPolicy: 'literal' });
		await waitFor(() => expect(input.readOnly).toBe(false));
		expect(vi.mocked(refinementApi.refinePrompt).mock.calls[0][1]?.signal?.aborted).toBe(true);
		pending.resolve({ success: true, refinedPrompt: 'Must not apply' });
		await pending.promise;
		expect(input.value).toBe('Original draft');
		expect(screen.getByRole('button', { name: 'Refine prompt' })).toBeTruthy();
	});

	it('places Refine before expanded composer and Start and enforces draft limits', async () => {
		const { messageInput } = await renderReady();
		const open = screen.getByRole('button', { name: 'Open expanded composer' });
		const refine = screen.getByRole('button', { name: 'Refine prompt' });
		const start = screen.getByRole('button', { name: 'Start session' });

		expect(refine.compareDocumentPosition(open) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
		expect(open.compareDocumentPosition(start) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
		expect((refine as HTMLButtonElement).disabled).toBe(true);

		await fireEvent.input(messageInput, { target: { value: 'A draft to improve' } });
		expect((refine as HTMLButtonElement).disabled).toBe(false);
		await fireEvent.input(messageInput, {
			target: { value: 'x'.repeat(PROMPT_REFINEMENT_DRAFT_MAX_LENGTH + 1) },
		});
		expect((refine as HTMLButtonElement).disabled).toBe(true);
	});

	it('moves secondary actions into a working overflow menu when space is constrained', async () => {
		vi.mocked(refinementApi.refinePrompt).mockResolvedValueOnce({
			success: true,
			refinedPrompt: 'A refined request from the overflow menu.',
		});
		const { container, messageInput } = await renderReady();
		await fireEvent.input(messageInput, { target: { value: 'Refine this from the menu' } });
		await constrainComposerActions(container);

		expect(screen.queryByRole('button', { name: 'Open expanded composer' })).toBeNull();
		expect(screen.queryByRole('button', { name: 'Refine prompt' })).toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: 'More composer actions' }));
		expect(screen.getByRole('menuitem', { name: 'Open expanded composer' })).toBeTruthy();
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Refine prompt' }));

		await waitFor(() =>
			expect(messageInput.value).toBe('A refined request from the overflow menu.'),
		);
	});

	it('keeps the Script picker usable from constrained settings overflow', async () => {
		const { container, messageInput, onStartChat } = await renderReady();
		await fireEvent.input(messageInput, { target: { value: 'Launch from settings overflow' } });
		await constrainComposerActions(container);
		await fireEvent.click(screen.getByRole('button', { name: 'More model settings' }));
		await fireEvent.click(screen.getByRole('menuitem', { name: /Script permissions/ }));
		await fireEvent.click(await screen.findByRole('button', { name: /^Off\b/ }));
		const start = screen.getByRole('button', { name: 'Start session' }) as HTMLButtonElement;
		await waitFor(() => expect(start.disabled).toBe(false));
		await fireEvent.keyDown(messageInput, { key: 'Enter' });
		expect(onStartChat).toHaveBeenCalledExactlyOnceWith(
			expect.objectContaining({ chatScriptPermissions: 'off' }),
			expect.any(String),
		);
	});

	it('live-syncs the expanded editor and restores compact focus and selection on close', async () => {
		const { messageInput } = await renderReady();
		await fireEvent.input(messageInput, { target: { value: 'Draft from compact' } });
		messageInput.setSelectionRange(2, 7);

		await fireEvent.click(screen.getByRole('button', { name: 'Open expanded composer' }));
		const editor = (await screen.findByRole('textbox', {
			name: 'Expanded composer text',
		})) as HTMLTextAreaElement;
		await settleExpandedDialogOpen();
		expect(editor.value).toBe('Draft from compact');

		await fireEvent.input(editor, { target: { value: 'Edited in expanded mode' } });
		expect(messageInput.value).toBe('Edited in expanded mode');
		editor.setSelectionRange(3, 9);
		await fireEvent.pointerUp(editor);

		await fireEvent.click(
			within(screen.getByRole('dialog')).getByRole('button', {
				name: 'Close expanded editor',
			}),
		);
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		expect(messageInput.value).toBe('Edited in expanded mode');
		expect(messageInput.selectionStart).toBe(3);
		expect(messageInput.selectionEnd).toBe(9);
		expect(document.activeElement).toBe(messageInput);
	});

	it('locks every draft mutation while refining and preserves attachments on success', async () => {
		const pending = deferredRefinement();
		vi.mocked(refinementApi.refinePrompt).mockReturnValueOnce(pending.promise);
		const { container, messageInput, onStartChat } = await renderReady();
		await fireEvent.input(messageInput, { target: { value: 'Keep this draft' } });
		const fileInput = container.querySelector('input[type="file"]') as HTMLInputElement;
		await fireEvent.change(fileInput, {
			target: { files: [new File(['image'], 'original.png', { type: 'image/png' })] },
		});

		await fireEvent.click(screen.getByRole('button', { name: 'Refine prompt' }));
		await waitFor(() => expect(refinementApi.refinePrompt).toHaveBeenCalledOnce());
		const [, options] = vi.mocked(refinementApi.refinePrompt).mock.calls[0];
		expect(messageInput.readOnly).toBe(true);
		expect(fileInput.disabled).toBe(true);
		expect(
			(screen.getByRole('button', { name: 'Open expanded composer' }) as HTMLButtonElement)
				.disabled,
		).toBe(true);
		expect(
			(screen.getByRole('button', { name: 'Refining prompt...' }) as HTMLButtonElement).disabled,
		).toBe(true);
		expect(
			(screen.getByRole('button', { name: 'Add to prompt' }) as HTMLButtonElement).disabled,
		).toBe(true);
		expect(
			(
				screen.getByRole('button', {
					name: 'Remove attachment original.png',
				}) as HTMLButtonElement
			).disabled,
		).toBe(true);

		messageInput.value = 'Synthetic mutation';
		await fireEvent.input(messageInput);
		expect(messageInput.value).toBe('Keep this draft');
		await fireEvent.change(fileInput, {
			target: { files: [new File(['late'], 'late.png', { type: 'image/png' })] },
		});
		await fireEvent.keyDown(messageInput, { key: 'Enter' });
		expect(onStartChat).not.toHaveBeenCalled();

		pending.resolve({ success: true, refinedPrompt: 'A precise new-chat request.' });
		await waitFor(() => expect(messageInput.value).toBe('A precise new-chat request.'));
		expect(screen.getByRole('button', { name: 'Remove attachment original.png' })).toBeTruthy();
		expect(screen.queryByRole('button', { name: 'Remove attachment late.png' })).toBeNull();
		expect(messageInput.readOnly).toBe(false);
		expect(messageInput.selectionStart).toBe(messageInput.value.length);
		expect(document.activeElement).toBe(messageInput);
		expect((options?.signal as AbortSignal).aborted).toBe(false);
	});

	it('keeps refinement running when the expanded editor closes', async () => {
		const pending = deferredRefinement();
		vi.mocked(refinementApi.refinePrompt).mockReturnValueOnce(pending.promise);
		const { messageInput } = await renderReady();
		await fireEvent.input(messageInput, { target: { value: 'Expanded source' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Open expanded composer' }));
		const editor = (await screen.findByRole('textbox', {
			name: 'Expanded composer text',
		})) as HTMLTextAreaElement;
		await settleExpandedDialogOpen();
		const dialog = screen.getByRole('dialog');

		await fireEvent.click(within(dialog).getByRole('button', { name: 'Refine prompt' }));
		const [, options] = vi.mocked(refinementApi.refinePrompt).mock.calls[0];
		expect(editor.readOnly).toBe(true);
		expect(messageInput.readOnly).toBe(true);
		emitLastPromptEditorTextChange('Synthetic expanded mutation');
		expect(messageInput.value).toBe('Expanded source');

		await fireEvent.click(within(dialog).getByRole('button', { name: 'Close expanded editor' }));
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		expect((options?.signal as AbortSignal).aborted).toBe(false);
		expect(screen.getByRole('button', { name: 'Cancel prompt refinement' })).toBeTruthy();
		expect(document.activeElement).toBe(messageInput);

		pending.resolve({ success: true, refinedPrompt: 'Refined after closing the editor' });
		await waitFor(() => expect(messageInput.value).toBe('Refined after closing the editor'));
		expect(document.activeElement).toBe(messageInput);
	});

	it('keeps the draft and returns focus to the prompt when refinement fails', async () => {
		const pending = Promise.withResolvers<RefinePromptResponse>();
		vi.mocked(refinementApi.refinePrompt).mockReturnValueOnce(pending.promise);
		const { messageInput, onStartChat } = await renderReady();
		await fireEvent.input(messageInput, { target: { value: 'Draft that stays' } });
		const refine = screen.getByRole('button', { name: 'Refine prompt' }) as HTMLButtonElement;
		refine.focus();
		await fireEvent.click(refine);
		await waitFor(() => expect(refinementApi.refinePrompt).toHaveBeenCalledOnce());
		expect(messageInput.readOnly).toBe(true);

		pending.reject(new Error('Synthetic refinement outage'));
		await waitFor(() => expect(messageInput.readOnly).toBe(false));

		expect(messageInput.value).toBe('Draft that stays');
		expect(
			screen.getByText(
				'The prompt could not be refined. Check the refinement model in Settings and try again.',
			),
		).toBeTruthy();
		expect(
			(screen.getByRole('button', { name: 'Refine prompt' }) as HTMLButtonElement).disabled,
		).toBe(false);
		expect(document.activeElement).toBe(messageInput);
		const start = screen.getByRole('button', { name: 'Start session' }) as HTMLButtonElement;
		await waitFor(() => expect(start.disabled).toBe(false));
		await fireEvent.click(start);
		expect(onStartChat).toHaveBeenCalledExactlyOnceWith(
			expect.objectContaining({ firstMessage: 'Draft that stays' }),
			expect.any(String),
		);
	});
});
