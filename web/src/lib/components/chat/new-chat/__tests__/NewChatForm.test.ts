import { globalPreamble } from '$lib/components/preambles/__tests__/preamble-fixtures.js';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { makeRemoteSettingsSnapshot } from '$lib/stores/__tests__/remote-settings-snapshot-fixture';
import { settled, tick, type ComponentProps } from 'svelte';
import { loadComposerMarkdownEditor } from '../../composer/composer-markdown-editor-loader.js';
import NewChatFormTestHost from './NewChatFormTestHost.svelte';
import * as settingsApi from '$lib/api/settings';
import * as gitApi from '$lib/api/git';
import * as filesApi from '$lib/api/files';
import { ApiError } from '$lib/api/client';
import { validateStart, type ValidateStartResponse } from '$lib/api/chats';
import * as snippetsApi from '$lib/api/preamble-expansion';
import * as clientChatId from '$shared/client-chat-id';
import * as preamblesApi from '$lib/api/chat-preambles';
import type { PreambleSelectionPreviewResponse } from '$lib/api/chat-preambles';
import { parseChatId } from '$shared/chat-id';
import { DIRECT_OPENAI_CHAT_COMPLETIONS_COMPATIBLE_AGENT_ID } from '$shared/agents';
import type { PreamblesSnapshot } from '$shared/preambles';
import { localExecutor, remoteExecutor, localScope } from '$lib/executors/__tests__/fixtures';
import { ModelCatalogStore, type ModelOption } from '$lib/agents/model-catalog-store.svelte';
import type { MobileSendKey } from '$lib/chat/composer/preference-definitions.js';
import { nativeCatalogAgent } from '../../../../../test/model-catalog';
import type { ExecutorsStore } from '$lib/executors/executors-store.svelte';
import type { RemoteSettingsStore } from '$lib/stores/remote-settings.svelte';
import type { PreamblesStore } from '$lib/preambles/preambles-store.svelte.js';
import { getExecutorScriptPolicy, getWorkspaceScriptPolicy } from '$lib/api/script-permissions';
import {
	cliPreset,
	scriptPreset,
	type WorkspaceScriptPolicySnapshot,
} from '$shared/script-permissions';
async function openInsertWindow(label = 'Add to message'): Promise<void> {
	await fireEvent.click(screen.getByRole('button', { name: label }));
	const menuItem = screen.queryByRole('menuitem', { name: new RegExp(label) });
	if (menuItem) await fireEvent.click(menuItem);
}
vi.mock('../../composer/composer-markdown-editor-loader.js', () => ({
	loadComposerMarkdownEditor: vi.fn(() => new Promise(() => {})),
}));

const PROSPECTIVE_CHAT_ID = parseChatId('1787471053739199');
const RESEEDED_CHAT_ID = parseChatId('1787471053739200');
const validate = vi.mocked(validateStart);

vi.mock('$lib/api/chats', () => ({
	validateStart: vi.fn(),
}));

vi.mock('$lib/api/script-permissions', () => ({
	getWorkspaceScriptPolicy: vi.fn(() => new Promise(() => {})),
	getExecutorScriptPolicy: vi.fn(() => new Promise(() => {})),
}));

vi.mock('$lib/api/chat-preambles', () => ({
	preambleSelectionPreview: vi.fn(async (request: { projectPath: string }) => ({
		success: true,
		canonicalProjectPath: request.projectPath,
		orderedPreambleIds: [],
		projection: { catalogRevision: 0, eligiblePreambles: [], unavailable: [] },
	})),
}));

vi.mock('$lib/api/git', () => ({
	getGitWorktrees: vi.fn(),
}));

vi.mock('$lib/api/files', () => ({
	browseDirectory: vi.fn(async () => []),
	createDirectory: vi.fn(),
}));

vi.mock('$lib/api/settings', () => ({
	getRemoteSettings: vi.fn(),
	updateRemoteSettings: vi.fn(),
}));

vi.mock('$lib/api/preamble-expansion', async (importOriginal) => {
	const actual = await importOriginal<typeof import('$lib/api/preamble-expansion')>();
	return { ...actual, expandPreamble: vi.fn() };
});

vi.mock('$shared/client-chat-id', () => ({
	createClientChatId: vi.fn(() => '1787471053739199'),
}));

function stubMatchMedia(matches: boolean): void {
	vi.stubGlobal(
		'matchMedia',
		vi.fn().mockImplementation(() => ({
			matches,
			addEventListener: vi.fn(),
			removeEventListener: vi.fn(),
			addListener: vi.fn(),
			removeListener: vi.fn(),
		})),
	);
}

async function renderLoadedForm(props: ComponentProps<typeof NewChatFormTestHost> = {}) {
	validate.mockResolvedValue({ valid: true, isGitRepo: false });
	vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(
		makeRemoteSettingsSnapshot({ paths: { recentProjectPaths: ['/workspace/project'] } }),
	);
	const view = render(NewChatFormTestHost, props);
	await waitFor(() => {
		expect(screen.queryByRole('status', { name: 'Loading chat defaults...' })).toBeNull();
	});
	return view;
}

async function renderSubmittableForm(
	onStartChat: () => void,
	props: {
		executionPolicy?: 'conversation' | 'literal';
		supportsImages?: boolean;
		sendByShiftEnter?: boolean;
		mobileSendKey?: MobileSendKey;
		isMobile?: boolean;
		keyboardHeight?: number;
		snippetTrigger?: string;
		snippetTemplate?: string;
		snippetDefaultArguments?: string;
		preambleSnapshot?: PreamblesSnapshot;
		onRemoteSettings?: (store: RemoteSettingsStore) => void;
	} = {},
): Promise<HTMLTextAreaElement> {
	await renderLoadedForm({ ...props, onStartChat });

	const messageInput = screen.getByPlaceholderText(
		'How can I help you today?',
	) as HTMLTextAreaElement;
	await fireEvent.input(messageInput, { target: { value: 'first line' } });

	await waitFor(() => {
		const submit = screen.getByRole('button', { name: 'Start session' }) as HTMLButtonElement;
		expect(submit.disabled).toBe(false);
	});

	return messageInput;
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

function previewResponse(
	catalogRevision: number,
	id: string,
	title: string,
): PreambleSelectionPreviewResponse {
	return {
		success: true,
		canonicalProjectPath: '/workspace/project',
		orderedPreambleIds: [id],
		projection: {
			catalogRevision,
			eligiblePreambles: [{ id, title }],
			unavailable: [],
		},
	};
}

function setAntigravityModels(catalog: ModelCatalogStore, models: ModelOption[]): void {
	catalog.agentMetadata = { antigravity: nativeCatalogAgent('antigravity', models) };
	catalog.agentModels = { antigravity: models };
	catalog.lastValidatedAt = Date.now();
}

async function openReadOnlyCustomEditor(): Promise<HTMLElement> {
	await fireEvent.click(screen.getByRole('button', {
		name: 'Script permissions: Use executor settings',
	}));
	await waitFor(() => {
		expect((screen.getByRole('button', { name: /^Read-only / }) as HTMLButtonElement).disabled).toBe(false);
	});
	await fireEvent.click(screen.getByRole('button', { name: /^Read-only / }));
	await fireEvent.click(await screen.findByRole('button', { name: 'Script permissions: Read-only' }));
	await waitFor(() => {
		expect((screen.getByRole('button', { name: /^Custom / }) as HTMLButtonElement).disabled).toBe(false);
	});
	await fireEvent.click(screen.getByRole('button', { name: /^Custom / }));
	return screen.findByRole('dialog', { name: 'Custom Script permissions' });
}

describe('NewChatForm', () => {
	beforeEach(() => {
		vi.mocked(getWorkspaceScriptPolicy).mockReset().mockImplementation(() => new Promise(() => {}));
		vi.mocked(getExecutorScriptPolicy).mockReset().mockImplementation(() => new Promise(() => {}));
	});

	it.each([localExecutor, remoteExecutor])(
		'submits a project-only seed on $id with the retained prompt',
		async (executor) => {
			stubMatchMedia(false);
			validate.mockResolvedValue({ valid: true, isGitRepo: false });
			vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(makeRemoteSettingsSnapshot());
			const onStartChat = vi.fn();
			render(NewChatFormTestHost, {
				onStartChat,
				executorSnapshots: [localExecutor, remoteExecutor],
				seed: {
					prefill: 'Synthetic project prompt',
					project: { executorId: executor.id, projectPath: '/workspace/selected' },
				},
			});
			await waitFor(() =>
				expect(screen.queryByRole('status', { name: 'Loading chat defaults...' })).toBeNull(),
			);
			expect(screen.getByRole('textbox', { name: 'Project Path' })).toHaveProperty(
				'value',
				'/workspace/selected',
			);
			expect(screen.getByPlaceholderText('How can I help you today?')).toHaveProperty(
				'value',
				'Synthetic project prompt',
			);
			await waitFor(() =>
				expect(screen.getByRole('button', { name: 'Start session' })).toHaveProperty(
					'disabled',
					false,
				),
			);
			await fireEvent.click(screen.getByRole('button', { name: 'Start session' }));
			expect(onStartChat).toHaveBeenCalledWith(
				expect.objectContaining({
					executorId: executor.id,
					projectPath: '/workspace/selected',
					firstMessage: 'Synthetic project prompt',
				}),
				PROSPECTIVE_CHAT_ID,
			);
		},
	);

	it('retries failed limits while keeping Off and inheritance available', async () => {
		stubMatchMedia(false);
		const warning = vi.spyOn(console, 'warn').mockImplementation(() => {});
		const secondAttempt = Promise.withResolvers<WorkspaceScriptPolicySnapshot>();
		const thirdAttempt = Promise.withResolvers<WorkspaceScriptPolicySnapshot>();
		vi.mocked(getWorkspaceScriptPolicy)
			.mockRejectedValueOnce(new Error('Synthetic limits outage'))
			.mockReturnValueOnce(secondAttempt.promise)
			.mockReturnValueOnce(thirdAttempt.promise);
		const onStartChat = vi.fn();
		const input = await renderSubmittableForm(onStartChat);
		await waitFor(() => expect(warning).toHaveBeenCalledOnce());
		await fireEvent.click(screen.getByRole('button', {
			name: 'Script permissions: Use executor settings',
		}));
		expect(getWorkspaceScriptPolicy).toHaveBeenCalledTimes(2);
		expect(await screen.findByText(/Loading Script limits/)).toBeTruthy();
		expect((screen.getByRole('button', { name: /^Off / }) as HTMLButtonElement).disabled).toBe(false);
		expect((screen.getByRole('button', { name: /^Use executor settings / }) as HTMLButtonElement).disabled).toBe(false);
		for (const name of ['Read-only', 'Standard', 'Privileged']) {
			expect((screen.getByRole('button', { name: new RegExp(`^${name} `) }) as HTMLButtonElement).disabled).toBe(false);
		}
		expect((screen.getByRole('button', { name: /^Custom / }) as HTMLButtonElement).disabled).toBe(true);
		expect(screen.queryByRole('dialog', { name: 'Custom Script permissions' })).toBeNull();
		secondAttempt.reject(new Error('Synthetic retry failure'));
		await fireEvent.click(await screen.findByRole('button', { name: 'Retry' }));
		expect(getWorkspaceScriptPolicy).toHaveBeenCalledTimes(3);
		await fireEvent.click(screen.getByRole('button', { name: /^Off / }));
		await fireEvent.keyDown(input, { key: 'Enter' });
		expect(onStartChat).toHaveBeenCalledExactlyOnceWith(
			expect.objectContaining({ chatScriptPermissions: 'off' }),
			PROSPECTIVE_CHAT_ID,
		);
		thirdAttempt.resolve({
			policyRevision: 'workspace-1',
			localScript: { scope: 'this-executor', limit: 'standard' },
			initialScript: { scope: 'this-executor', limit: 'read-only' },
			initialCli: { scope: 'this-executor', rules: cliPreset('off') },
		});
		warning.mockRestore();
	});

	it('revalidates on open without closing the fresh picker', async () => {
		stubMatchMedia(false);
		const refreshed = Promise.withResolvers<WorkspaceScriptPolicySnapshot>();
		vi.mocked(getWorkspaceScriptPolicy)
			.mockResolvedValueOnce({
				policyRevision: 'workspace-1',
				localScript: { scope: 'this-executor', limit: 'standard' },
				initialScript: { scope: 'this-executor', limit: 'read-only' },
				initialCli: { scope: 'this-executor', rules: cliPreset('off') },
			})
			.mockReturnValueOnce(refreshed.promise);
		await renderSubmittableForm(vi.fn());
		await fireEvent.click(screen.getByRole('button', {
			name: 'Script permissions: Use executor settings',
		}));
		expect(getWorkspaceScriptPolicy).toHaveBeenCalledTimes(2);
		const picker = await screen.findByRole('dialog', { name: 'Script permissions' });
		const custom = screen.getByRole('button', { name: /^Custom / }) as HTMLButtonElement;
		expect(custom.disabled).toBe(true);
		expect((screen.getByRole('button', { name: /^Standard / }) as HTMLButtonElement).disabled).toBe(false);
		expect((screen.getByRole('button', { name: /^Off / }) as HTMLButtonElement).disabled).toBe(false);
		expect((screen.getByRole('button', { name: /^Use executor settings / }) as HTMLButtonElement).disabled).toBe(false);
		refreshed.resolve({
			policyRevision: 'workspace-2',
			localScript: { scope: 'this-executor', limit: 'read-only' },
			initialScript: { scope: 'this-executor', limit: 'read-only' },
			initialCli: { scope: 'this-executor', rules: cliPreset('off') },
		});
		await waitFor(() => expect(custom.disabled).toBe(false));
		expect(picker.isConnected).toBe(true);
		expect(screen.getByRole('dialog', { name: 'Script permissions' })).toBe(picker);
	});

	it('discards a stale Custom edit when Local policy changes and preserves Read-only', async () => {
		stubMatchMedia(false);
		const changed = Promise.withResolvers<WorkspaceScriptPolicySnapshot>();
		let policyChanged = false;
		vi.mocked(getWorkspaceScriptPolicy).mockImplementation(() => {
			if (policyChanged) return changed.promise;
			return Promise.resolve({
				policyRevision: 'workspace-1',
				localScript: { scope: 'this-executor', limit: 'standard' },
				initialScript: { scope: 'this-executor', limit: 'read-only' },
				initialCli: { scope: 'this-executor', rules: cliPreset('off') },
			});
		});
		let remoteSettings!: RemoteSettingsStore;
		const onStartChat = vi.fn();
		await renderSubmittableForm(onStartChat, {
			onRemoteSettings: (store) => (remoteSettings = store),
		});
		const editor = await openReadOnlyCustomEditor();
		await fireEvent.change(screen.getByRole('combobox', { name: 'Start, resume and stop child chats' }), {
			target: { value: 'allow' },
		});
		const readsBeforeChange = vi.mocked(getWorkspaceScriptPolicy).mock.calls.length;
		policyChanged = true;
		remoteSettings.applySnapshot(makeRemoteSettingsSnapshot({ version: 2 }));
		const save = within(editor).getByRole('button', { name: 'Save' }) as HTMLButtonElement;
		await waitFor(() => expect(save.disabled).toBe(true));
		expect(editor.isConnected).toBe(true);
		expect(vi.mocked(getWorkspaceScriptPolicy).mock.calls.length).toBeGreaterThan(readsBeforeChange);
		expect(screen.queryByText('Loading current executor Script limits...')).toBeNull();
		expect(screen.getByRole('button', { name: 'Script permissions: Read-only' })).toBeTruthy();
		changed.resolve({
			policyRevision: 'workspace-2',
			localScript: { scope: 'this-executor', limit: 'read-only' },
			initialScript: { scope: 'this-executor', limit: 'read-only' },
			initialCli: { scope: 'this-executor', rules: cliPreset('off') },
		});
		await waitFor(() => expect(editor.isConnected).toBe(false));
		await waitFor(() => expect(screen.queryByText('Loading current executor Script limits...')).toBeNull());
		await fireEvent.click(screen.getByRole('button', { name: 'Start session' }));
		expect(onStartChat).toHaveBeenCalledExactlyOnceWith(
			expect.objectContaining({
				chatScriptPermissions: 'read-only',
			}),
			PROSPECTIVE_CHAT_ID,
		);
	});

	it('preserves a Custom draft across confirmed revalidation with unchanged policy', async () => {
		stubMatchMedia(false);
		const revalidated = Promise.withResolvers<WorkspaceScriptPolicySnapshot>();
		let revalidating = false;
		vi.mocked(getWorkspaceScriptPolicy).mockImplementation(() => {
			if (revalidating) return revalidated.promise;
			return Promise.resolve({
				policyRevision: 'workspace-1',
				localScript: { scope: 'this-executor', limit: 'standard' },
				initialScript: { scope: 'this-executor', limit: 'read-only' },
				initialCli: { scope: 'this-executor', rules: cliPreset('off') },
			});
		});
		let remoteSettings!: RemoteSettingsStore;
		const onStartChat = vi.fn();
		await renderSubmittableForm(onStartChat, {
			onRemoteSettings: (store) => (remoteSettings = store),
		});
		const editor = await openReadOnlyCustomEditor();
		await fireEvent.change(screen.getByRole('combobox', { name: 'Start, resume and stop child chats' }), {
			target: { value: 'ask' },
		});
		revalidating = true;
		remoteSettings.applySnapshot(makeRemoteSettingsSnapshot({ version: 2, pinnedChatIds: ['1700000000000001'] }));
		const save = within(editor).getByRole('button', { name: 'Save' }) as HTMLButtonElement;
		await waitFor(() => expect(save.disabled).toBe(true));
		expect(editor.isConnected).toBe(true);
		revalidated.resolve({
			policyRevision: 'workspace-2',
			localScript: { scope: 'this-executor', limit: 'standard' },
			initialScript: { scope: 'this-executor', limit: 'read-only' },
			initialCli: { scope: 'this-executor', rules: cliPreset('off') },
		});
		await waitFor(() => expect(save.disabled).toBe(false));
		expect(editor.isConnected).toBe(true);
		expect(screen.getByRole('combobox', { name: 'Start, resume and stop child chats' })).toHaveProperty('value', 'ask');
		await fireEvent.click(save);
		await screen.findByRole('button', { name: 'Script permissions: Custom' });
		await fireEvent.click(screen.getByRole('button', { name: 'Start session' }));
		expect(onStartChat).toHaveBeenCalledExactlyOnceWith(
			expect.objectContaining({
				chatScriptPermissions: {
					rules: { ...scriptPreset('read-only'), run_child_chats: 'ask' },
				},
			}),
			PROSPECTIVE_CHAT_ID,
		);
	});

	it('preserves a Custom draft across unrelated optimistic settings events', async () => {
		stubMatchMedia(false);
		vi.mocked(getWorkspaceScriptPolicy).mockResolvedValue({
			policyRevision: 'workspace-1',
			localScript: { scope: 'this-executor', limit: 'standard' },
			initialScript: { scope: 'this-executor', limit: 'read-only' },
			initialCli: { scope: 'this-executor', rules: cliPreset('off') },
		});
		let remoteSettings!: RemoteSettingsStore;
		const onStartChat = vi.fn();
		await renderSubmittableForm(onStartChat, {
			onRemoteSettings: (store) => (remoteSettings = store),
		});
		const editor = await openReadOnlyCustomEditor();
		await fireEvent.change(screen.getByRole('combobox', { name: 'Start, resume and stop child chats' }), {
			target: { value: 'ask' },
		});
		const readsBeforeChange = vi.mocked(getWorkspaceScriptPolicy).mock.calls.length;
		remoteSettings.applyOptimisticSnapshot(makeRemoteSettingsSnapshot({ pinnedChatIds: ['1700000000000001'] }));
		await tick();
		const save = within(editor).getByRole('button', { name: 'Save' }) as HTMLButtonElement;
		expect(vi.mocked(getWorkspaceScriptPolicy)).toHaveBeenCalledTimes(readsBeforeChange);
		expect(save.disabled).toBe(false);
		expect(editor.isConnected).toBe(true);
		await fireEvent.click(save);
		await screen.findByRole('button', { name: 'Script permissions: Custom' });
		await fireEvent.click(screen.getByRole('button', { name: 'Start session' }));
		expect(onStartChat).toHaveBeenCalledExactlyOnceWith(
			expect.objectContaining({
				chatScriptPermissions: {
					rules: { ...scriptPreset('read-only'), run_child_chats: 'ask' },
				},
			}),
			PROSPECTIVE_CHAT_ID,
		);
	});

	it.each([false, true])(
		'carries a picked Script restriction into keyboard launch (narrow viewport: %s)',
		async (narrowViewport) => {
			stubMatchMedia(narrowViewport);
			const onStartChat = vi.fn();
			const input = await renderSubmittableForm(onStartChat);
			const picker = screen.getByRole('button', {
				name: 'Script permissions: Use executor settings',
			});
			expect(picker.closest('[data-composer-toolbar]')).not.toBeNull();
			await fireEvent.click(picker);
			await fireEvent.click(await screen.findByRole('button', { name: /^Off\b/ }));
			expect(screen.getByRole('button', { name: 'Script permissions: Off' })).toBeTruthy();
			if (narrowViewport) {
				await fireEvent.click(screen.getByRole('button', { name: 'Start session' }));
			} else {
				await fireEvent.keyDown(input, { key: 'Enter' });
			}
			expect(onStartChat).toHaveBeenCalledExactlyOnceWith(
				expect.objectContaining({ chatScriptPermissions: 'off' }),
				PROSPECTIVE_CHAT_ID,
			);
		},
	);

	it('explains why a copied direct agent cannot start when direct chats are disabled', async () => {
		stubMatchMedia(false);
		validate.mockResolvedValue({ valid: true, isGitRepo: false });
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(makeRemoteSettingsSnapshot());
		const onStartChat = vi.fn();
		render(NewChatFormTestHost, { allowDirectChats: false, onStartChat, seed: {
			prefill: 'Synthetic scheduled prompt',
			startup: { executorId: 'local', agentId: 'direct-openai-compatible', projectPath: '/workspace/project',
				model: 'chat-model', apiProviderId: null, modelEndpointId: null, modelProtocol: null,
				permissionMode: 'default', thinkingMode: 'none', agentSettingsById: {}, tags: [],
				preambleChoice: { mode: 'defaults' } },
		} });
		await waitFor(() => expect(screen.queryByRole('status', { name: 'Loading chat defaults...' })).toBeNull());
		expect(await screen.findByText('The selected agent is not available for new chats.')).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Start session' })).toHaveProperty('disabled', true);
		await fireEvent.keyDown(screen.getByPlaceholderText('How can I help you today?'), { key: 'Enter', ctrlKey: true });
		expect(onStartChat).not.toHaveBeenCalled();
	});

	it('connects the formatted New Chat input to the shared Markdown editor', async () => {
		stubMatchMedia(false);
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(makeRemoteSettingsSnapshot());
		render(NewChatFormTestHost, { composerInputMode: 'formatted' });
		await waitFor(() => expect(loadComposerMarkdownEditor).toHaveBeenCalled());
	});

	it.each([
		['source', 'conversation'],
		['formatted', 'literal'],
	] as const)('keeps %s / %s input in the source editor', async (composerInputMode, executionPolicy) => {
		stubMatchMedia(false);
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(makeRemoteSettingsSnapshot());
		render(NewChatFormTestHost, { composerInputMode, executionPolicy });
		await waitFor(() => expect(screen.queryByRole('status', { name: 'Loading chat defaults...' })).toBeNull());
		expect(loadComposerMarkdownEditor).not.toHaveBeenCalled();
	});

	it.each(['path', 'catalog'])('keeps a hung %s retry visible and replaceable', async kind => {
		stubMatchMedia(false);
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(
			makeRemoteSettingsSnapshot({ paths: { recentProjectPaths: ['/workspace/project'] } }),
		);
		const catalog = new ModelCatalogStore();
		setAntigravityModels(catalog, [{ value: 'default', label: 'Default' }]);
		vi.spyOn(catalog, 'refreshIfStale').mockResolvedValue();
		const force = vi.spyOn(catalog, 'forceRefresh').mockImplementation(() => {
			catalog.isRefreshing = true;
			return new Promise<void>(() => {});
		});
		const failure = 'Synthetic ' + kind + ' failure';
		validate.mockClear().mockResolvedValue({ valid: true });
		if (kind === 'path') {
			validate.mockRejectedValueOnce(new Error(failure))
				.mockReturnValueOnce(new Promise(() => {}))
				.mockReturnValueOnce(new Promise(() => {}));
		} else {
			catalog.lastValidatedAt = null;
			catalog.error = failure;
		}
		render(NewChatFormTestHost, { catalog });
		const initial = await screen.findByRole('button', { name: 'Retry' });
		expect(screen.getByText(failure)).toBeTruthy();
		vi.useFakeTimers();
		try {
			await fireEvent.click(initial);
			const retry = screen.getByRole('button', { name: 'Retrying...' });
			expect(retry.getAttribute('aria-busy')).toBe('true');
			await vi.advanceTimersByTimeAsync(1_999);
			expect(retry).toHaveProperty('disabled', true);
			await vi.advanceTimersByTimeAsync(1);
			expect(screen.getByText(failure)).toBeTruthy();
			expect(screen.getByRole('button', { name: 'Retrying...' })).toBe(retry);
			expect(retry).toHaveProperty('disabled', false);
			await fireEvent.click(retry);
			if (kind === 'path') {
				expect(validate).toHaveBeenCalledTimes(3);
				expect(validate.mock.calls[1]?.[1]?.signal?.aborted).toBe(true);
			} else {
				expect(force).toHaveBeenCalledTimes(2);
			}
		} finally {
			vi.useRealTimers();
		}
	});

	it('retains cached selection and text while catalog failure blocks click and Enter until retry', async () => {
		stubMatchMedia(false);
		validate.mockResolvedValue({ valid: true, isGitRepo: false });
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(makeRemoteSettingsSnapshot({ paths: { recentProjectPaths: ['/workspace/project'] } }));
		const onStartChat = vi.fn();
		const onRetryCatalog = vi.fn(async () => {});
		const view = render(NewChatFormTestHost, { onStartChat, onRetryCatalog });
		await waitFor(() => {
			expect(screen.queryByRole('status', { name: 'Loading chat defaults...' })).toBeNull();
		});
		const input = screen.getByPlaceholderText('How can I help you today?');
		await fireEvent.input(input, { target: { value: 'Synthetic cached-catalog prompt' } });
		const submit = screen.getByRole('button', { name: 'Start session' }) as HTMLButtonElement;
		await waitFor(() => expect(submit.disabled).toBe(false));

		await view.rerender({ catalogValidated: false });
		expect(screen.getByText('Loading models...')).toBeTruthy();
		expect(submit.disabled).toBe(true);
		await view.rerender({ catalogValidated: false, catalogError: 'Synthetic catalog failure' });
		expect(screen.getByText('Synthetic catalog failure')).toBeTruthy();
		await fireEvent.click(submit);
		expect(await fireEvent.keyDown(input, { key: 'Enter' })).toBe(false);
		expect(onStartChat).not.toHaveBeenCalled();
		expect((input as HTMLTextAreaElement).value).toBe('Synthetic cached-catalog prompt');
		await fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
		expect(onRetryCatalog).toHaveBeenCalledOnce();

		await view.rerender({ catalogValidated: true, catalogError: null });
		await waitFor(() => expect(submit.disabled).toBe(false));
		await fireEvent.keyDown(input, { key: 'Enter' });
		expect(onStartChat).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ firstMessage: 'Synthetic cached-catalog prompt' }), PROSPECTIVE_CHAT_ID);
	});

	afterEach(() => {
		delete window.__GARCON_NATIVE__;
		localStorage.clear();
		vi.unstubAllGlobals();
		vi.mocked(filesApi.browseDirectory).mockReset().mockResolvedValue([]);
		vi.mocked(filesApi.createDirectory).mockReset();
		vi.mocked(snippetsApi.expandPreamble).mockReset();
		vi.mocked(clientChatId.createClientChatId).mockReset();
		vi.mocked(clientChatId.createClientChatId).mockReturnValue(PROSPECTIVE_CHAT_ID);
		vi.mocked(preamblesApi.preambleSelectionPreview).mockReset();
		vi.mocked(preamblesApi.preambleSelectionPreview).mockImplementation(async (request) => ({
			success: true,
			canonicalProjectPath: request.projectPath,
			orderedPreambleIds: request.orderedPreambleIds ?? [],
			projection: { catalogRevision: 0, eligiblePreambles: [], unavailable: [] },
		}));
	});

	it('disables writing assistance from the initial keyboard environment until disconnect', async () => {
		stubMatchMedia(false);
		let disconnect!: () => void;
		window.__GARCON_NATIVE__ = {
			version: 1,
			requestServerChooser() {},
			keyboard: {
				setSteerShortcutActive() {},
				environment: () => ({ hardwareConnected: true, softwareHeight: 0 }),
				subscribeEnvironment(listener) {
					disconnect = () => listener({ hardwareConnected: false, softwareHeight: 0 });
					return () => {};
				},
			},
		};
		await renderLoadedForm();
		const input = screen.getByPlaceholderText('How can I help you today?');
		const attributes = () =>
			['autocorrect', 'autocapitalize', 'spellcheck', 'writingsuggestions'].map(key => input.getAttribute(key));
		expect(attributes()).toEqual(['off', 'none', 'false', 'false']);
		disconnect();
		await tick();
		expect(attributes()).toEqual([null, null, null, null]);
	});

	it('retains explicit helpers and submits literal slash source unchanged', async () => {
		stubMatchMedia(false);
		const onStartChat = vi.fn();
		const input = await renderSubmittableForm(onStartChat, { executionPolicy: 'literal' });
		expect(screen.queryByRole('button', { name: 'Change prompts and scripts' })).toBeNull();
		expect(screen.getByRole('button', { name: 'Refine prompt' })).toBeTruthy();
		const firstMessage = '/s untouched\n  ';
		await fireEvent.input(input, { target: { value: firstMessage } });
		await fireEvent.keyDown(input, { key: 'Enter' });
		expect(onStartChat).toHaveBeenCalledExactlyOnceWith(
			expect.objectContaining({ firstMessage }),
			PROSPECTIVE_CHAT_ID,
		);
		expect(snippetsApi.expandPreamble).not.toHaveBeenCalled();
	});

	it('reveals the form after settings and loads preamble data independently', async () => {
		stubMatchMedia(false);
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(
			makeRemoteSettingsSnapshot({ paths: { recentProjectPaths: ['/workspace/project'] } }),
		);
		const validation = Promise.withResolvers<ValidateStartResponse>();
		validate.mockReturnValue(validation.promise);
		const catalog = Promise.withResolvers<PreamblesSnapshot>();
		const preview = Promise.withResolvers<PreambleSelectionPreviewResponse>();
		const loadPreambles = vi.fn(() => catalog.promise);
		vi.mocked(preamblesApi.preambleSelectionPreview).mockReturnValueOnce(preview.promise);

		render(NewChatFormTestHost, {
			props: {
				preambleSnapshot: null,
				loadPreambles,
			},
		});

		const content = document.querySelector<HTMLElement>('[data-slot="new-chat-form-content"]')!;
		await waitFor(() => {
			expect(content.classList.contains('invisible')).toBe(false);
			expect(content.hasAttribute('inert')).toBe(false);
			expect(screen.queryByRole('status', { name: 'Loading chat defaults...' })).toBeNull();
		});
		expect(screen.getByText('Loading prompts and scripts…')).toBeTruthy();
		expect(loadPreambles).not.toHaveBeenCalled();
		expect(preamblesApi.preambleSelectionPreview).not.toHaveBeenCalled();

		await waitFor(() => expect(validate).toHaveBeenCalledOnce());
		validation.resolve({ valid: true, isGitRepo: false });
		await waitFor(() => expect(preamblesApi.preambleSelectionPreview).toHaveBeenCalledOnce());
		expect(content.classList.contains('invisible')).toBe(false);
		preview.resolve({
			success: true,
			canonicalProjectPath: '/workspace/project',
			orderedPreambleIds: [],
			projection: { catalogRevision: 1, eligiblePreambles: [], unavailable: [] },
		});
		expect(await screen.findByText('None')).toBeTruthy();

		await fireEvent.click(screen.getByRole('button', { name: 'Change prompts and scripts' }));
		await waitFor(() => expect(loadPreambles).toHaveBeenCalledOnce());
		expect(screen.getByText('Loading prompts and scripts...')).toBeTruthy();
		catalog.resolve({ revision: 1, preambles: [] });
		await waitFor(() => expect(screen.queryByText('Loading prompts and scripts...')).toBeNull());
		expect(preamblesApi.preambleSelectionPreview).toHaveBeenCalledOnce();
		expect(screen.getByText('None')).toBeTruthy();
	});

	it('refreshes previews when the catalog is newer and after later revisions', async () => {
		stubMatchMedia(false);
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(
			makeRemoteSettingsSnapshot({ paths: { recentProjectPaths: ['/workspace/project'] } }),
		);
		validate.mockResolvedValue({ valid: true, isGitRepo: false });
		vi.mocked(preamblesApi.preambleSelectionPreview)
			.mockResolvedValueOnce(previewResponse(1, '3502b645-222b-49d2-ac39-1c91f9fb1174', 'First'))
			.mockResolvedValueOnce(previewResponse(2, 'e767feba-8cbf-4ec4-9b16-f907bcb40836', 'Second'))
			.mockResolvedValueOnce(previewResponse(3, 'fe5ff036-59fc-40ad-86ab-e069f96713c8', 'Third'));
		let preambles!: PreamblesStore;

		render(NewChatFormTestHost, {
			props: {
				preambleSnapshot: null,
				onPreambles: (store) => (preambles = store),
			},
		});

		expect(await screen.findByText('First')).toBeTruthy();
		preambles.applySnapshot({ revision: 2, preambles: [] });
		expect(await screen.findByText('Second')).toBeTruthy();
		expect(preamblesApi.preambleSelectionPreview).toHaveBeenCalledTimes(2);

		preambles.applySnapshot({ revision: 3, preambles: [] });
		expect(await screen.findByText('Third')).toBeTruthy();
		expect(preamblesApi.preambleSelectionPreview).toHaveBeenCalledTimes(3);
	});

	it('refreshes a stale preview that resolves after the catalog loads', async () => {
		stubMatchMedia(false);
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(
			makeRemoteSettingsSnapshot({ paths: { recentProjectPaths: ['/workspace/project'] } }),
		);
		validate.mockResolvedValue({ valid: true, isGitRepo: false });
		const firstPreview = Promise.withResolvers<PreambleSelectionPreviewResponse>();
		vi.mocked(preamblesApi.preambleSelectionPreview)
			.mockReturnValueOnce(firstPreview.promise)
			.mockResolvedValueOnce(previewResponse(2, 'e767feba-8cbf-4ec4-9b16-f907bcb40836', 'Current'));
		let preambles!: PreamblesStore;

		render(NewChatFormTestHost, {
			props: {
				preambleSnapshot: null,
				onPreambles: (store) => (preambles = store),
			},
		});

		await waitFor(() => expect(preamblesApi.preambleSelectionPreview).toHaveBeenCalledOnce());
		preambles.applySnapshot({ revision: 2, preambles: [] });
		firstPreview.resolve(previewResponse(1, '3502b645-222b-49d2-ac39-1c91f9fb1174', 'Stale'));

		expect(await screen.findByText('Current')).toBeTruthy();
		expect(preamblesApi.preambleSelectionPreview).toHaveBeenCalledTimes(2);
	});

	it('refreshes the preview after an invalidation while icons load the catalog once', async () => {
		stubMatchMedia(false);
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(
			makeRemoteSettingsSnapshot({ paths: { recentProjectPaths: ['/workspace/project'] } }),
		);
		validate.mockResolvedValue({ valid: true, isGitRepo: false });
		const firstId = '3502b645-222b-49d2-ac39-1c91f9fb1174';
		const secondId = 'e767feba-8cbf-4ec4-9b16-f907bcb40836';
		vi.mocked(preamblesApi.preambleSelectionPreview)
			.mockResolvedValueOnce(previewResponse(1, firstId, 'First'))
			.mockResolvedValueOnce(previewResponse(2, secondId, 'Second'));
		const loadPreambles = vi.fn()
			.mockResolvedValueOnce({ revision: 1, preambles: [], restorablePreambles: [] })
			.mockResolvedValueOnce({ revision: 2, preambles: [], restorablePreambles: [] });
		let preambles!: PreamblesStore;

		render(NewChatFormTestHost, {
			props: {
				preambleSnapshot: null,
				loadPreambles,
				onPreambles: (store) => (preambles = store),
			},
		});

		expect(await screen.findByText('First')).toBeTruthy();
		await waitFor(() => expect(loadPreambles).toHaveBeenCalledTimes(1));
		await preambles.refreshIfLoaded();
		expect(await screen.findByText('Second')).toBeTruthy();
		for (let i = 0; i < 10; i++) await Promise.resolve();
		expect(preamblesApi.preambleSelectionPreview).toHaveBeenCalledTimes(2);
		expect(loadPreambles).toHaveBeenCalledTimes(2);
	});

	it.each([
		{ isMobile: false, executor: localExecutor },
		{ isMobile: true, executor: localExecutor },
		{ isMobile: false, executor: remoteExecutor },
		{ isMobile: true, executor: remoteExecutor },
	])('revalidates the same path after creating its directory ($executor.kind, mobile: $isMobile)', async ({ isMobile, executor }) => {
		stubMatchMedia(isMobile);
		const projectPath = `${executor.projectBasePath}/fresh`;
		let created = false;
		validate.mockImplementation(async (path) =>
			path === projectPath && !created
				? { valid: false, errorCode: 'path_not_found' }
				: { valid: true, isGitRepo: false },
		);
		vi.mocked(filesApi.browseDirectory).mockImplementation(async (path) => {
			if (path === projectPath && !created) {
				throw new ApiError(404, 'File or directory not found', 'FILE_NOT_FOUND');
			}
			return [];
		});
		vi.mocked(filesApi.createDirectory).mockImplementation(async () => {
			created = true;
			return { name: 'fresh', path: projectPath, type: 'directory' };
		});
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(makeRemoteSettingsSnapshot({
			paths: { recentProjectPaths: ['/workspace'], byExecutor: {} },
			recentAgentSettings: [{
				agentId: 'claude', model: 'opus', executorId: executor.id,
				apiProviderId: null, modelEndpointId: null, modelProtocol: null,
			}],
		}));
		const onStartChat = vi.fn();
		render(NewChatFormTestHost, {
			onStartChat,
			executorSnapshots: [localExecutor, {
				...remoteExecutor, executorServices: localExecutor.executorServices,
			}],
		});
		await waitFor(() => expect(screen.queryByRole('status', { name: 'Loading chat defaults...' })).toBeNull());
		const pathInput = screen.getByRole<HTMLInputElement>('textbox', { name: 'Project Path' });
		await fireEvent.input(pathInput, { target: { value: projectPath } });
		await screen.findByText('Path does not exist.');
		const messageInput = screen.getByPlaceholderText('How can I help you today?');
		await fireEvent.input(messageInput, { target: { value: 'Synthetic first message' } });
		const submit = screen.getByRole<HTMLButtonElement>('button', { name: 'Start session' });
		expect(submit.disabled).toBe(true);
		await fireEvent.focus(pathInput);
		await fireEvent.click(await screen.findByRole('button', { name: 'Create directory "fresh"' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Create' }));
		await waitFor(() => expect(filesApi.createDirectory).toHaveBeenCalledExactlyOnceWith({
			executorId: executor.id, parentPath: executor.projectBasePath, name: 'fresh',
		}));
		await waitFor(() => expect(screen.queryByRole('textbox', { name: 'Directory name' })).toBeNull());
		if (isMobile) await fireEvent.click(screen.getByRole('button', { name: 'Select this directory' }));
		expect(pathInput.value).toBe(projectPath);
		await waitFor(() => expect(submit.disabled).toBe(false));
		expect(screen.queryByText('Path does not exist.')).toBeNull();
		expect(validate).toHaveBeenLastCalledWith(projectPath, { signal: expect.any(AbortSignal), executorId: executor.id });
		if (isMobile) await fireEvent.click(submit);
		else await fireEvent.keyDown(messageInput, { key: 'Enter' });
		expect(onStartChat).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
			executorId: executor.id, projectPath, firstMessage: 'Synthetic first message',
		}), PROSPECTIVE_CHAT_ID);
	});

	it('reveals the replacement form after reopening while the current path is invalid', async () => {
		stubMatchMedia(false);
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(
			makeRemoteSettingsSnapshot({ paths: { recentProjectPaths: ['/workspace/project'] } }),
		);
		validate
			.mockResolvedValue({
				valid: false,
				error: 'Path does not exist',
				errorCode: 'path_not_found',
			})
			.mockResolvedValueOnce({ valid: true, isGitRepo: false });

		render(NewChatFormTestHost);

		await waitFor(() => {
			expect(screen.queryByRole('status', { name: 'Loading chat defaults...' })).toBeNull();
		});
		await waitFor(() => expect(preamblesApi.preambleSelectionPreview).toHaveBeenCalledOnce());
		const pathInput = screen.getByRole('textbox', { name: 'Project Path' });
		await fireEvent.input(pathInput, { target: { value: '/workspace/missing' } });
		await screen.findByText('Path does not exist.');
		expect(await screen.findByText('Prompts and scripts unavailable')).toBeTruthy();
		expect(screen.queryByRole('alert')).toBeNull();
		expect(screen.queryByRole('button', { name: 'Refresh' })).toBeNull();

		const reseedButton = screen.getByTestId('reseed-new-chat');
		reseedButton.focus();
		await fireEvent.click(reseedButton);

		await waitFor(() => {
			expect(screen.queryByRole('status', { name: 'Loading chat defaults...' })).toBeNull();
			const content = document.querySelector<HTMLElement>('[data-slot="new-chat-form-content"]')!;
			expect(content.classList.contains('invisible')).toBe(false);
		});
		expect(document.activeElement).toBe(screen.getByPlaceholderText('How can I help you today?'));
	});

	it('summarizes eligible preambles with responsive overflow counts', async () => {
		stubMatchMedia(false);
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(
			makeRemoteSettingsSnapshot({ paths: { recentProjectPaths: ['/workspace/project'] } }),
		);
		validate.mockResolvedValue({ valid: true, isGitRepo: false });
		const projectedPreambles = [
			{
				id: '3502b645-222b-49d2-ac39-1c91f9fb1174',
				title: 'Repository conventions for exceptionally narrow workspaces',
			},
			{ id: 'e767feba-8cbf-4ec4-9b16-f907bcb40836', title: 'Review checklist' },
			{ id: 'fe5ff036-59fc-40ad-86ab-e069f96713c8', title: 'Security constraints' },
			{ id: 'd6ca191b-1f76-43df-982b-1f2487df7346', title: 'Coding conventions' },
			{ id: 'e6792ec7-b484-420c-bf7b-b4d202b216a5', title: 'Release requirements' },
		] as const;
		vi.mocked(preamblesApi.preambleSelectionPreview).mockResolvedValue({
			success: true,
			canonicalProjectPath: '/workspace/project',
			orderedPreambleIds: projectedPreambles.map((preamble) => preamble.id),
			projection: {
				catalogRevision: 1,
				eligiblePreambles: [...projectedPreambles],
				unavailable: [],
			},
		});

		render(NewChatFormTestHost);

		expect(
			await screen.findByText('Repository conventions for exceptionally narrow workspaces'),
		).toBeTruthy();
		expect(screen.getByText('Review checklist')).toBeTruthy();
		expect(screen.getByText('Security constraints')).toBeTruthy();
		expect(screen.queryByText('Coding conventions')).toBeNull();
		expect(
			screen.getByText('Security constraints').closest('[data-slot="new-chat-preamble-pill"]')
				?.className,
		).toContain('hidden');
		const label = document.querySelector<HTMLElement>('[data-slot="new-chat-preambles-label"]');
		const pills = document.querySelectorAll<HTMLElement>('[data-slot="new-chat-preamble-pill"]');
		const narrowOverflow = document.querySelector<HTMLElement>(
			'[data-slot="new-chat-preambles-overflow-narrow"]',
		);
		const wideOverflow = document.querySelector<HTMLElement>(
			'[data-slot="new-chat-preambles-overflow-wide"]',
		);
		expect(label?.textContent?.trim()).toBe('Prompts & scripts');
		expect(pills).toHaveLength(3);
		expect(narrowOverflow?.textContent?.trim()).toBe('+4');
		expect(wideOverflow?.textContent?.trim()).toBe('+2');
	});

	it('clears all preambles immediately without submitting the form', async () => {
		stubMatchMedia(false);
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(
			makeRemoteSettingsSnapshot({ paths: { recentProjectPaths: ['/workspace/project'] } }),
		);
		validate.mockResolvedValue({ valid: true, isGitRepo: false });
		const preambleId = '3502b645-222b-49d2-ac39-1c91f9fb1174';
		const clearedPreview = Promise.withResolvers<PreambleSelectionPreviewResponse>();
		vi.mocked(preamblesApi.preambleSelectionPreview)
			.mockResolvedValueOnce(previewResponse(1, preambleId, 'Repository conventions'))
			.mockReturnValueOnce(clearedPreview.promise);
		const onStartChat = vi.fn();

		render(NewChatFormTestHost, { props: { onStartChat } });

		expect(await screen.findByText('Repository conventions')).toBeTruthy();
		const messageInput = screen.getByPlaceholderText('How can I help you today?');
		await fireEvent.input(messageInput, { target: { value: 'Start without preambles' } });
		const start = screen.getByRole('button', { name: 'Start session' }) as HTMLButtonElement;
		await waitFor(() => expect(start.disabled).toBe(false));
		const edit = screen.getByRole('button', { name: 'Change prompts and scripts' });
		const clear = screen.getByRole('button', { name: 'Clear' }) as HTMLButtonElement;
		expect(clear.type).toBe('button');
		expect(edit.nextElementSibling).toBe(clear);

		await fireEvent.click(clear);

		expect(onStartChat).not.toHaveBeenCalled();
		await waitFor(() => expect(preamblesApi.preambleSelectionPreview).toHaveBeenCalledTimes(2));
		expect(preamblesApi.preambleSelectionPreview).toHaveBeenLastCalledWith(
			expect.objectContaining({ orderedPreambleIds: [] }),
		);
		await fireEvent.click(start);
		expect(onStartChat).toHaveBeenCalledWith(
			expect.objectContaining({ orderedPreambleIds: [] }),
			PROSPECTIVE_CHAT_ID,
		);

		clearedPreview.resolve({
			success: true,
			canonicalProjectPath: '/workspace/project',
			orderedPreambleIds: [],
			projection: { catalogRevision: 1, eligiblePreambles: [], unavailable: [] },
		});
		expect(await screen.findByText('None')).toBeTruthy();
	});

	it('retries a failed automatic preamble preview without opening the picker', async () => {
		stubMatchMedia(false);
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(
			makeRemoteSettingsSnapshot({ paths: { recentProjectPaths: ['/workspace/project'] } }),
		);
		validate.mockResolvedValue({ valid: true, isGitRepo: false });
		const preambleId = '3502b645-222b-49d2-ac39-1c91f9fb1174';
		vi.mocked(preamblesApi.preambleSelectionPreview)
			.mockRejectedValueOnce(new Error('preview unavailable'))
			.mockResolvedValueOnce({
				success: true,
				canonicalProjectPath: '/workspace/project',
				orderedPreambleIds: [preambleId],
				projection: {
					catalogRevision: 1,
					eligiblePreambles: [{ id: preambleId, title: 'Recovered default' }],
					unavailable: [],
				},
			});

		render(NewChatFormTestHost);

		expect((await screen.findByRole('alert')).textContent?.trim()).toBe(
			'Prompts and scripts unavailable',
		);
		const retry = screen.getByRole('button', { name: 'Refresh' });
		const edit = screen.getByRole('button', {
			name: 'Change prompts and scripts',
		}) as HTMLButtonElement;
		expect(edit.disabled).toBe(true);

		await fireEvent.click(retry);

		expect(await screen.findByText('Recovered default')).toBeTruthy();
		expect(edit.disabled).toBe(false);
		expect(screen.queryByRole('button', { name: 'Refresh' })).toBeNull();
	});

	it('keeps path focus after the initial prompt focus has been delivered', async () => {
		stubMatchMedia(false);
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(makeRemoteSettingsSnapshot());
		vi.useFakeTimers();
		try {
			render(NewChatFormTestHost);
			await vi.advanceTimersByTimeAsync(0);
			const prompt = screen.getByPlaceholderText('How can I help you today?');
			expect(document.activeElement).toBe(prompt);
			const path = screen.getByRole('textbox', { name: 'Project Path' });
			path.focus();
			await vi.advanceTimersByTimeAsync(50);
			expect(document.activeElement).toBe(path);
		} finally {
			cleanup();
			vi.useRealTimers();
		}
	});

	it('does not submit on Enter or Shift+Enter on mobile by default (newline)', async () => {
		stubMatchMedia(true);
		const onStartChat = vi.fn();
		const messageInput = await renderSubmittableForm(onStartChat, { sendByShiftEnter: true });

		const plainEnter = await fireEvent.keyDown(messageInput, { key: 'Enter' });
		const shiftEnter = await fireEvent.keyDown(messageInput, { key: 'Enter', shiftKey: true });

		expect(onStartChat).not.toHaveBeenCalled();
		expect(plainEnter).toBe(true);
		expect(shiftEnter).toBe(true);
	});

	it('submits on Enter on desktop', async () => {
		stubMatchMedia(false);
		const onStartChat = vi.fn();
		const messageInput = await renderSubmittableForm(onStartChat);

		await fireEvent.keyDown(messageInput, { key: 'Enter' });

		expect(onStartChat).toHaveBeenCalledTimes(1);
		expect(onStartChat.mock.calls[0]?.[1]).toBe(PROSPECTIVE_CHAT_ID);
	});

	it.each([false, true])(
		'submits on Cmd+Enter without steering (mobile layout: %s)',
		async (mobileLayout) => {
			stubMatchMedia(mobileLayout);
			const onStartChat = vi.fn();
			const messageInput = await renderSubmittableForm(onStartChat, { isMobile: mobileLayout });

			const notPrevented = await fireEvent.keyDown(messageInput, {
				key: 'Enter',
				metaKey: true,
			});

			expect(notPrevented).toBe(false);
			expect(onStartChat).toHaveBeenCalledTimes(1);
		},
	);

	it('keeps Ctrl+Enter native in New Chat', async () => {
		stubMatchMedia(false);
		const onStartChat = vi.fn();
		const messageInput = await renderSubmittableForm(onStartChat);

		const notPrevented = await fireEvent.keyDown(messageInput, { key: 'Enter', ctrlKey: true });

		expect(notPrevented).toBe(true);
		expect(onStartChat).not.toHaveBeenCalled();
	});

	it.each([
		{ keyboardHeight: 0, submits: true },
		{ keyboardHeight: 300, submits: false },
	])(
		'mobile Shift+Enter for shift-enter with keyboardHeight $keyboardHeight submits: $submits',
		async ({ keyboardHeight, submits }) => {
			stubMatchMedia(true);
			const onStartChat = vi.fn();
			const messageInput = await renderSubmittableForm(onStartChat, {
				isMobile: true,
				mobileSendKey: 'shift-enter',
				keyboardHeight,
			});

			const notPrevented = await fireEvent.keyDown(messageInput, {
				key: 'Enter',
				shiftKey: true,
			});

			expect(onStartChat).toHaveBeenCalledTimes(submits ? 1 : 0);
			expect(notPrevented).toBe(!submits);
		},
	);

	it.each([
		{ keyboardHeight: 300, submits: false },
		{ keyboardHeight: 0, submits: true },
	])(
		'desktop layout Shift+Enter with sendByShiftEnter and keyboardHeight $keyboardHeight submits: $submits',
		async ({ keyboardHeight, submits }) => {
			stubMatchMedia(false);
			const onStartChat = vi.fn();
			const messageInput = await renderSubmittableForm(onStartChat, {
				isMobile: false,
				sendByShiftEnter: true,
				keyboardHeight,
			});

			const notPrevented = await fireEvent.keyDown(messageInput, {
				key: 'Enter',
				shiftKey: true,
			});

			expect(onStartChat).toHaveBeenCalledTimes(submits ? 1 : 0);
			expect(notPrevented).toBe(!submits);
		},
	);

	it('submits on Enter and keeps Shift+Enter newline when mobileSendKey is enter', async () => {
		stubMatchMedia(true);
		const onStartChat = vi.fn();
		const messageInput = await renderSubmittableForm(onStartChat, {
			isMobile: true,
			mobileSendKey: 'enter',
			keyboardHeight: 300,
		});

		await fireEvent.keyDown(messageInput, { key: 'Enter' });
		expect(onStartChat).toHaveBeenCalledTimes(1);

		const shiftNotPrevented = await fireEvent.keyDown(messageInput, {
			key: 'Enter',
			shiftKey: true,
		});
		expect(shiftNotPrevented).toBe(true);
		expect(onStartChat).toHaveBeenCalledTimes(1);
	});

	it('leaves Enter in the project path to an active input method', async () => {
		stubMatchMedia(false);
		const messageInput = await renderSubmittableForm(vi.fn());
		const pathInput = screen.getByRole('textbox', { name: 'Project Path' });
		pathInput.focus();
		await fireEvent.keyDown(pathInput, { key: 'Enter', isComposing: true });
		await fireEvent.keyDown(pathInput, { key: 'Enter', keyCode: 229 });
		expect(document.activeElement).toBe(pathInput);
		await fireEvent.keyDown(pathInput, { key: 'Enter' });
		expect(document.activeElement).toBe(messageInput);
	});

	it('does not submit on composing Enter or keyCode 229 in New Chat', async () => {
		stubMatchMedia(false);
		const onStartChat = vi.fn();
		const messageInput = await renderSubmittableForm(onStartChat);

		await fireEvent.keyDown(messageInput, { key: 'Enter', isComposing: true });
		await fireEvent.keyDown(messageInput, { key: 'Enter', keyCode: 229 });
		await fireEvent.keyDown(messageInput, { key: 'Enter', metaKey: true, isComposing: true });

		expect(onStartChat).not.toHaveBeenCalled();
	});

	it('blocks click and Enter after the selected endpoint disappears', async () => {
		stubMatchMedia(false);
		validate.mockResolvedValue({ valid: true, isGitRepo: false });
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(
			makeRemoteSettingsSnapshot({
				paths: { recentProjectPaths: ['/workspace/project'] },
				recentAgentSettings: [
					{
						agentId: DIRECT_OPENAI_CHAT_COMPLETIONS_COMPATIBLE_AGENT_ID,
						model: 'chat-model',
						apiProviderId: 'test-provider',
						modelEndpointId: 'test_openai',
						modelProtocol: 'openai-compatible',
					},
				],
			}),
		);
		const onStartChat = vi.fn();
		const view = render(NewChatFormTestHost, {
			props: {
				allowDirectChats: true,
				endpointBackedDirectModel: true,
				modelsAvailable: true,
				onStartChat,
			},
		});

		await waitFor(() => {
			expect(screen.queryByRole('status', { name: 'Loading chat defaults...' })).toBeNull();
		});
		const messageInput = screen.getByPlaceholderText('How can I help you today?');
		await fireEvent.input(messageInput, { target: { value: 'first line' } });
		await waitFor(() => {
			expect(
				(screen.getByRole('button', { name: 'Start session' }) as HTMLButtonElement).disabled,
			).toBe(false);
		});

		await view.rerender({ catalogVersion: 1, modelsAvailable: false });

		const submit = screen.getByRole('button', { name: 'Start session' }) as HTMLButtonElement;
		await waitFor(() => {
			expect(screen.getByText('Model unavailable')).toBeTruthy();
			expect(submit.disabled).toBe(true);
		});
		await fireEvent.click(submit);
		await fireEvent.keyDown(messageInput, { key: 'Enter' });
		expect(onStartChat).not.toHaveBeenCalled();
	});

	it('shows a centered spinner and hides the composer until settings load', async () => {
		const pending = Promise.withResolvers<Awaited<ReturnType<typeof settingsApi.getRemoteSettings>>>();
		vi.mocked(settingsApi.getRemoteSettings).mockReturnValueOnce(pending.promise);

		const { container } = render(NewChatFormTestHost);

		const projectPathInput = screen.getByLabelText('Project Path');
		const messageInput = screen.getByPlaceholderText('How can I help you today?');
		const hiddenFormContainer = container.querySelector(
			'[data-slot="new-chat-form-content"][aria-hidden="true"]',
		);

		expect(screen.getByRole('status', { name: 'Loading chat defaults...' })).toBeTruthy();
		expect(hiddenFormContainer).toBeTruthy();
		expect(hiddenFormContainer?.contains(projectPathInput)).toBe(true);
		expect(hiddenFormContainer?.contains(messageInput)).toBe(true);

		pending.resolve(
			makeRemoteSettingsSnapshot({
				paths: { recentProjectPaths: ['/workspace/project'] },
			}),
		);

		await waitFor(() => {
			expect(screen.queryByRole('status', { name: 'Loading chat defaults...' })).toBeNull();
		});
		expect(
			container.querySelector('[data-slot="new-chat-form-content"][aria-hidden="true"]'),
		).toBeNull();
		expect(
			container
				.querySelector('[data-slot="new-chat-form-content"][aria-hidden="false"]')
				?.contains(projectPathInput),
		).toBe(true);
		expect(
			container
				.querySelector('[data-slot="new-chat-form-content"][aria-hidden="false"]')
				?.contains(messageInput),
		).toBe(true);
	});

	it('does not add bottom padding outside the shared composer bar', () => {
		const pending = Promise.withResolvers<Awaited<ReturnType<typeof settingsApi.getRemoteSettings>>>();
		vi.mocked(settingsApi.getRemoteSettings).mockReturnValueOnce(pending.promise);

		render(NewChatFormTestHost);

		const messageInput = screen.getByPlaceholderText('How can I help you today?');
		expect(messageInput.parentElement?.className).not.toContain('pb-1.5');
	});

	it('renders agent thinking as a toolbar button instead of a combobox', async () => {
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(
			makeRemoteSettingsSnapshot({ paths: { recentProjectPaths: ['/workspace/project'] } }),
		);

		render(NewChatFormTestHost);

		const thinkingButton = await screen.findByRole('button', { name: 'Thinking: Auto' });
		expect(screen.queryByRole('combobox', { name: 'Thinking' })).toBeNull();
		expect(thinkingButton.closest('[data-slot="composer-bottom-bar"]')).toBeTruthy();

		await fireEvent.click(thinkingButton);
		const options = await screen.findAllByRole('menuitemradio');
		expect(options.map((option) => option.querySelector('.font-medium')?.textContent)).toEqual([
			'Auto',
			'On',
			'Off',
		]);
		expect(screen.getByText('Lets Claude decide when extended thinking is useful.')).toBeTruthy();
		expect(screen.getByText('Uses extended thinking for every response.')).toBeTruthy();
		expect(screen.getByText('Answers without extended thinking.')).toBeTruthy();
		await fireEvent.click(screen.getByRole('menuitemradio', { name: /^On/ }));
		expect(screen.getByRole('button', { name: 'Thinking: On' })).toBeTruthy();
	});

	it('lets a pin start drafting immediately without admitting a pending or invalid path', async () => {
		stubMatchMedia(false);
		validate.mockResolvedValue({ valid: true, isGitRepo: false });
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(makeRemoteSettingsSnapshot({
			paths: { recentProjectPaths: ['/workspace/project'], pinnedProjectPaths: ['/workspace/other'] },
		}));
		const onStartChat = vi.fn();
		render(NewChatFormTestHost, { onStartChat });
		const prompt = await screen.findByPlaceholderText('How can I help you today?');
		await fireEvent.input(prompt, { target: { value: 'Synthetic first message' } });
		const send = screen.getByRole<HTMLButtonElement>('button', { name: 'Start session' });
		await waitFor(() => expect(send.disabled).toBe(false));
		const validation = Promise.withResolvers<ValidateStartResponse>();
		validate.mockReturnValue(validation.promise);
		const pin = screen.getByRole('button', { name: '/workspace/other' });
		pin.focus();
		await fireEvent.click(pin);
		expect(pin.getAttribute('aria-pressed')).toBe('true');
		expect(document.activeElement).toBe(prompt);
		const expectSubmitBlocked = async () => {
			expect(send.disabled).toBe(true);
			await fireEvent.click(send);
			await fireEvent.keyDown(prompt, { key: 'Enter' });
			expect(onStartChat).not.toHaveBeenCalled();
		};
		await expectSubmitBlocked();
		validation.resolve({ valid: false, errorCode: 'path_not_found' });
		await screen.findByText('Path does not exist.');
		await expectSubmitBlocked();
		expect(document.activeElement).toBe(prompt);
	});

	it('does not treat a focused pin as a selection when executor discovery revalidates the path', async () => {
		validate.mockResolvedValue({ valid: true, isGitRepo: false });
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(makeRemoteSettingsSnapshot({
			paths: { recentProjectPaths: ['/workspace/project'], pinnedProjectPaths: ['/workspace/other'] },
		}));
		let executors!: ExecutorsStore;
		render(NewChatFormTestHost, { onExecutors: (store) => { executors = store; } });
		const marker = '[data-slot="project-path-field"] .text-status-success-foreground';
		await waitFor(() => expect(document.querySelector(marker)).toBeTruthy());
		const pin = screen.getByRole('button', { name: '/workspace/other' });
		const validation = Promise.withResolvers<ValidateStartResponse>();
		validate.mockClear().mockReturnValue(validation.promise);
		pin.focus();
		executors.applySnapshot([{ ...localExecutor, instanceId: 'discovered-instance' }]);
		await waitFor(() => expect(validate).toHaveBeenCalledWith('/workspace/project', { signal: expect.any(AbortSignal), executorId: 'local' }));
		validation.resolve({ valid: true, isGitRepo: false });
		await waitFor(() => expect(document.querySelector(marker)).toBeTruthy());
		expect(document.activeElement).toBe(pin);
	});

	it('shows a spinner while pinned project path persistence is pending', async () => {
		stubMatchMedia(false);
		validate.mockResolvedValue({ valid: true, isGitRepo: false });
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(
			makeRemoteSettingsSnapshot({ paths: { recentProjectPaths: ['/workspace/project'] } }),
		);
		const pending = Promise.withResolvers<Awaited<ReturnType<typeof settingsApi.updateRemoteSettings>>>();
		vi.mocked(settingsApi.updateRemoteSettings).mockReturnValueOnce(pending.promise);
		const onStartChat = vi.fn();

		render(NewChatFormTestHost, { props: { onStartChat } });

		await waitFor(() => {
			expect(screen.queryByRole('status', { name: 'Loading chat defaults...' })).toBeNull();
		});
		const messageInput = screen.getByPlaceholderText(
			'How can I help you today?',
		) as HTMLTextAreaElement;
		await fireEvent.input(messageInput, { target: { value: 'start while pin saves' } });
		const startButton = screen.getByRole('button', { name: 'Start session' }) as HTMLButtonElement;
		await waitFor(() => {
			expect(startButton.disabled).toBe(false);
		});

		const toggleButton = screen.getByRole('button', { name: 'Pin project path' });
		expect(document.querySelector('[data-slot="new-chat-pinned-paths-hint"]')?.classList.contains('rounded-md')).toBe(true);
		await fireEvent.click(toggleButton);

		const projectPathInput = screen.getByLabelText('Project Path') as HTMLInputElement;
		expect(toggleButton.getAttribute('aria-busy')).toBe('true');
		expect(toggleButton.querySelector('.animate-spin')).toBeTruthy();
		expect(projectPathInput.readOnly).toBe(true);
		expect(
			(screen.getByRole('button', { name: '/workspace/project' }) as HTMLButtonElement).disabled,
		).toBe(true);
		expect(startButton.disabled).toBe(false);

		await fireEvent.click(startButton);
		expect(onStartChat).toHaveBeenCalledTimes(1);

		pending.resolve({
			success: true,
			settings: makeRemoteSettingsSnapshot({
				version: 2,
				paths: {
					recentProjectPaths: ['/workspace/project'],
					pinnedProjectPaths: ['/workspace/project'],
				},
			}),
		});
		await waitFor(() => {
			expect(toggleButton.getAttribute('aria-busy')).toBe('false');
		});
	});

	it.each(['click', 'online', 'visibilitychange'])('recovers a failed project check on %s', async trigger => {
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(
			makeRemoteSettingsSnapshot({ paths: { recentProjectPaths: ['/workspace/project'] } }),
		);
		validate.mockRejectedValueOnce(new DOMException('raw', 'TimeoutError'))
			.mockResolvedValueOnce({ valid: true, isGitRepo: true });
		render(NewChatFormTestHost);
		expect(await screen.findByText('The request timed out. Please try again.')).toBeTruthy();
		const retry = screen.getByRole('button', { name: 'Retry' });
		if (trigger === 'click') await fireEvent.click(retry);
		else if (trigger === 'online') window.dispatchEvent(new Event('online'));
		else document.dispatchEvent(new Event('visibilitychange'));
		expect(await screen.findByRole('button', { name: 'Select a different worktree' })).toBeTruthy();
		expect(screen.queryByRole('button', { name: 'Retry' })).toBeNull();
	});

	it('opens the worktree picker as a separate dialog when the project is a git repo', async () => {
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(
			makeRemoteSettingsSnapshot({
				paths: { recentProjectPaths: ['/workspace/project'] },
			}),
		);
		validate.mockResolvedValue({
			valid: true,
			isGitRepo: true,
		});
		vi.mocked(gitApi.getGitWorktrees).mockResolvedValue({
			...localScope,
			worktrees: [
				{
					name: 'main',
					path: '/workspace/project',
					branch: 'main',
					isCurrent: true,
					isMain: true,
					isPathMissing: false,
					lastModifiedAt: null,
				},
			],
		});

		render(NewChatFormTestHost);

		const openButton = await screen.findByRole('button', { name: 'Select a different worktree' });
		await fireEvent.click(openButton);

		const worktreeDialog = await screen.findByRole('dialog', { name: 'Select worktree' });
		expect(worktreeDialog).toBeTruthy();
		expect(worktreeDialog.textContent).toContain('New worktree');

		await fireEvent.click(screen.getByRole('button', { name: 'Close' }));
		await waitFor(() => {
			expect(screen.queryByRole('dialog', { name: 'Select worktree' })).toBeNull();
		});
	});

	it.each([
		{ initial: 'default', model: 'default', discovered: false },
		{ initial: 'default', model: 'sample-model-high', discovered: true },
		{ initial: 'sample-model-high', model: 'default', discovered: true },
	])('starts a remote Antigravity chat with $model from $initial', async ({ initial, model, discovered }) => {
		stubMatchMedia(false);
		validate.mockResolvedValue({ valid: true, isGitRepo: false });
		const catalog = new ModelCatalogStore();
		setAntigravityModels(catalog.forExecutor(remoteExecutor.id), [
			{ value: 'default', label: 'Default' },
			...(discovered ? [{ value: 'sample-model-high', label: 'Sample model (High)' }] : []),
		]);
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(makeRemoteSettingsSnapshot({
			recentAgentSettings: [{
				executorId: remoteExecutor.id, agentId: 'antigravity', model: initial,
				apiProviderId: null, modelEndpointId: null, modelProtocol: null,
			}],
			paths: { byExecutor: { [remoteExecutor.id]: { recentPaths: ['/worker/project'], pinnedPaths: [] } } },
			executionDefaults: { byAgent: { antigravity: { permissionMode: 'plan' } } },
		}));
		const onStartChat = vi.fn();
		render(NewChatFormTestHost, { catalog, executorSnapshots: [localExecutor, remoteExecutor], onStartChat });
		const picker = await screen.findByRole('button', {
			name: initial === 'default' ? 'Antigravity Default' : 'Antigravity Sample model (High)',
		});
		await fireEvent.click(picker);
		await fireEvent.click(await screen.findByRole('option', { name: model === 'default' ? 'Default' : 'Sample model (High)' }));
		expect(screen.queryByRole('button', { name: /Thinking effort:/ })).toBeNull();
		const prompt = screen.getByPlaceholderText('How can I help you today?');
		await fireEvent.input(prompt, { target: { value: 'Synthetic prompt' } });
		const start = screen.getByRole<HTMLButtonElement>('button', { name: 'Start session' });
		await waitFor(() => expect(start.disabled).toBe(false));
		await fireEvent.click(start);
		expect(onStartChat).toHaveBeenCalledWith(expect.objectContaining({
			executorId: remoteExecutor.id, agentId: 'antigravity', model, permissionMode: 'plan',
			thinkingMode: 'none', modelEndpointId: null, apiProviderId: null, projectPath: '/worker/project',
		}), expect.any(String));
	});

	it('selects native Default when the new executor does not offer the previous Antigravity model', async () => {
		stubMatchMedia(false);
		const catalog = new ModelCatalogStore();
		setAntigravityModels(catalog, [{ value: 'local-only', label: 'Local model' }]);
		setAntigravityModels(catalog.forExecutor(remoteExecutor.id), [
			{ value: 'default', label: 'Default' },
			{ value: 'worker-model', label: 'Worker model' },
		]);
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(makeRemoteSettingsSnapshot({
			recentAgentSettings: [{
				executorId: localExecutor.id, agentId: 'antigravity', model: 'local-only',
				apiProviderId: null, modelEndpointId: null, modelProtocol: null,
			}],
			paths: { byExecutor: { [remoteExecutor.id]: { recentPaths: [], pinnedPaths: ['/worker/project'] } } },
		}));
		render(NewChatFormTestHost, { catalog, executorSnapshots: [localExecutor, remoteExecutor] });
		await screen.findByRole('button', { name: 'Antigravity Local model' });
		await fireEvent.click(screen.getByRole('button', { name: 'Other executors…' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Worker: /worker/project' }));
		expect(await screen.findByRole('button', { name: 'Antigravity Default' })).toBeTruthy();
	});

	it('opens the model selector at recents when multiple recent targets exist', async () => {
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(
			makeRemoteSettingsSnapshot({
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
						model: 'gpt-5.4',
						apiProviderId: null,
						modelEndpointId: null,
						modelProtocol: null,
					},
				],
			}),
		);

		render(NewChatFormTestHost);

		await waitFor(() => {
			expect(screen.queryByRole('status', { name: 'Loading chat defaults...' })).toBeNull();
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Claude Opus' }));

		expect(await screen.findByText('Recent models')).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Claude · Claude OAuth · Opus' })).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Codex · OpenAI OAuth · GPT-5.4' })).toBeTruthy();
		expect(screen.queryByRole('listbox', { name: 'Model' })).toBeNull();
	});

	it('hides direct agents and direct recents when direct chats are disabled', async () => {
		stubMatchMedia(false);
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(
			makeRemoteSettingsSnapshot({
				recentAgentSettings: [
					{
						agentId: 'direct-openai-compatible',
						model: 'chat-model',
						apiProviderId: null,
						modelEndpointId: null,
						modelProtocol: null,
					},
					{
						agentId: 'claude',
						model: 'opus',
						apiProviderId: null,
						modelEndpointId: null,
						modelProtocol: null,
					},
				],
			}),
		);

		render(NewChatFormTestHost);

		await waitFor(() => {
			expect(screen.queryByRole('status', { name: 'Loading chat defaults...' })).toBeNull();
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Claude Opus' }));

		expect(
			document.querySelector('[data-slot="model-selector-agent-group"][data-group="direct"]'),
		).toBeNull();
		expect(
			document.querySelector('[data-slot="model-selector-agent-group"][data-group="agents"]'),
		).toBeTruthy();
		expect(screen.queryByRole('button', { name: 'Chat Completions' })).toBeNull();
		expect(screen.queryByText('Direct (Chat Completions) · Chat Model')).toBeNull();
	});

	it('shows grouped direct agents when direct chats are enabled', async () => {
		stubMatchMedia(false);
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(
			makeRemoteSettingsSnapshot({
				recentAgentSettings: [
					{
						agentId: 'direct-openai-compatible',
						model: 'chat-model',
						apiProviderId: null,
						modelEndpointId: null,
						modelProtocol: null,
					},
				],
			}),
		);

		render(NewChatFormTestHost, { allowDirectChats: true });

		await waitFor(() => {
			expect(screen.queryByRole('status', { name: 'Loading chat defaults...' })).toBeNull();
		});
		const trigger = screen.getByRole('button', {
			name: /Direct \(Chat Completions\).*Chat Model/,
		});
		await fireEvent.click(trigger);

		const groupHeaders = Array.from(
			document.querySelectorAll<HTMLElement>('[data-slot="model-selector-agent-group"]'),
		);
		expect(groupHeaders.map((header) => header.textContent?.trim())).toEqual(['Direct', 'Agents']);
		expect(screen.getByRole('button', { name: 'Chat Completions' })).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Responses' })).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Anthropic' })).toBeTruthy();
	});

	it('reconciles an open direct selection when direct chats are disabled', async () => {
		stubMatchMedia(false);
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(
			makeRemoteSettingsSnapshot({
				recentAgentSettings: [
					{
						agentId: 'direct-openai-compatible',
						model: 'chat-model',
						apiProviderId: null,
						modelEndpointId: null,
						modelProtocol: null,
					},
					{
						agentId: 'claude',
						model: 'opus',
						apiProviderId: null,
						modelEndpointId: null,
						modelProtocol: null,
					},
				],
			}),
		);

		const view = render(NewChatFormTestHost, { allowDirectChats: true });
		await waitFor(() => {
			expect(
				screen.getByRole('button', {
					name: /Direct \(Chat Completions\).*Chat Model/,
				}),
			).toBeTruthy();
		});

		await view.rerender({ allowDirectChats: false });

		await waitFor(() => {
			expect(screen.getByRole('button', { name: 'Claude Opus' })).toBeTruthy();
		});
		expect(
			screen.queryByRole('button', {
				name: /Direct \(Chat Completions\).*Chat Model/,
			}),
		).toBeNull();
	});

	it('opens the model selector at the selected model when only one recent target exists', async () => {
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(makeRemoteSettingsSnapshot());

		render(NewChatFormTestHost);

		await waitFor(() => {
			expect(screen.queryByRole('status', { name: 'Loading chat defaults...' })).toBeNull();
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Claude Opus' }));

		const listbox = await screen.findByRole('listbox', { name: 'Model' });
		expect(listbox).toBeTruthy();
		expect(screen.queryByText('Recent models')).toBeNull();
	});

	it('expands /s review without waiting for the preamble preview', async () => {
		stubMatchMedia(false);
		vi.mocked(snippetsApi.expandPreamble).mockResolvedValueOnce({
			success: true,
			sourceId: '00000000-0000-4000-8000-0000000000a1',
			sourceUpdatedAt: '2026-01-01T00:00:00.000Z',
			contextExecutorId: 'local',
			contextProjectPath: '/workspace/project',
			expandedText: 'Review the API in /workspace/project',
		});
		const onStartChat = vi.fn();
		const pending = Promise.withResolvers<PreambleSelectionPreviewResponse>();
		vi.mocked(preamblesApi.preambleSelectionPreview).mockReturnValueOnce(pending.promise);
		const messageInput = await renderSubmittableForm(onStartChat);
		await fireEvent.input(messageInput, { target: { value: '/s review the API' } });

		const start = screen.getByRole('button', { name: 'Start session' });
		start.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true }));
		expect(document.activeElement).toBe(messageInput);

		await waitFor(() => expect(messageInput.value).toBe('Review the API in /workspace/project'));
		pending.reject(new Error('Preview failed'));
		expect(onStartChat).not.toHaveBeenCalled();
		expect(snippetsApi.expandPreamble).toHaveBeenCalledWith(
			{
				id: expect.any(String),
				arguments: { type: 'value', value: 'the API' },
				context: {
					type: 'new-chat',
					executorId: 'local',
					chatId: PROSPECTIVE_CHAT_ID,
					projectPath: '/workspace/project',
				},
			},
			expect.objectContaining({ signal: expect.any(AbortSignal) }),
		);

		await fireEvent.keyDown(messageInput, { key: 'Enter' });
		expect(onStartChat).toHaveBeenCalledTimes(1);
		expect(onStartChat).toHaveBeenCalledWith(
			expect.objectContaining({ firstMessage: 'Review the API in /workspace/project' }),
			PROSPECTIVE_CHAT_ID,
		);
	});
	it('attaches a script by /s into draft chips without changing saved selection or losing words', async () => {
		stubMatchMedia(false);
		const onStartChat = vi.fn();
		const scriptId = '00000000-0000-4000-8000-000000000001';
		const before = '00000000-0000-4000-8000-000000000002';
		vi.mocked(preamblesApi.preambleSelectionPreview).mockResolvedValue(
			previewResponse(1, before, 'Team'),
		);
		const input = await renderSubmittableForm(onStartChat, {
			preambleSnapshot: {
				revision: 1,
				preambles: [
					globalPreamble(before, 'Team', 'Team conventions'),
					{
						...globalPreamble(scriptId, 'Script: garcon-amp', ''),
						script: 'example',
						snippetShortName: 'amp',
					},
				],
			},
		});
		await screen.findByText('Team');
		const previewCallsBefore = vi.mocked(preamblesApi.preambleSelectionPreview).mock.calls.length;
		await fireEvent.input(input, { target: { value: '/s AMP review retry logic' } });
		await fireEvent.keyDown(input, { key: 'Enter' });

		await waitFor(() => expect(input.value).toBe('review retry logic'));
		expect(await screen.findByRole('button', { name: 'Remove Script: garcon-amp' })).toBeTruthy();
		expect(snippetsApi.expandPreamble).not.toHaveBeenCalled();
		expect(onStartChat).not.toHaveBeenCalled();
		expect(vi.mocked(preamblesApi.preambleSelectionPreview).mock.calls.length).toBe(
			previewCallsBefore,
		);
		await fireEvent.click(screen.getByRole('button', { name: 'Start session' }));
		expect(onStartChat).toHaveBeenCalledWith(
			expect.objectContaining({
				orderedPreambleIds: expect.arrayContaining([before, scriptId]),
			}),
			PROSPECTIVE_CHAT_ID,
		);
		const sentIds = onStartChat.mock.calls[0][0].orderedPreambleIds as string[];
		expect(sentIds).toHaveLength(2);
	});

	it('keeps a script draft chip removable and out of saved selection until sent', async () => {
		stubMatchMedia(false);
		const onStartChat = vi.fn();
		const scriptId = '00000000-0000-4000-8000-000000000001';
		const input = await renderSubmittableForm(onStartChat, {
			preambleSnapshot: {
				revision: 1,
				preambles: [
					{
						...globalPreamble(scriptId, 'Script: garcon-amp', ''),
						script: 'example',
						snippetShortName: 'amp',
					},
				],
			},
		});
		await fireEvent.input(input, { target: { value: '/s amp' } });
		await fireEvent.keyDown(input, { key: 'Enter' });
		await screen.findByRole('button', { name: 'Remove Script: garcon-amp' });
		expect(input.value).toBe('');

		await fireEvent.click(screen.getByRole('button', { name: 'Remove Script: garcon-amp' }));
		expect(screen.queryByRole('button', { name: 'Remove Script: garcon-amp' })).toBeNull();

		await fireEvent.input(input, { target: { value: 'plain start message' } });
		await waitFor(() =>
			expect(
				(screen.getByRole('button', { name: 'Start session' }) as HTMLButtonElement).disabled,
			).toBe(false),
		);
		await fireEvent.click(screen.getByRole('button', { name: 'Start session' }));
		await waitFor(() => expect(onStartChat).toHaveBeenCalledOnce());
		const sent = onStartChat.mock.calls[0][0];
		expect((sent.orderedPreambleIds ?? []).includes(scriptId)).toBe(false);
	});

	it('adds a script picked from palette as a draft chip and removes the trigger span', async () => {
		stubMatchMedia(false);
		const onStartChat = vi.fn();
		const scriptId = '00000000-0000-4000-8000-000000000001';
		const input = await renderSubmittableForm(onStartChat, {
			preambleSnapshot: {
				revision: 1,
				preambles: [
					{
						...globalPreamble(scriptId, 'Script: garcon-amp', ''),
						script: 'example',
						snippetShortName: 'amp',
					},
				],
			},
		});
		await inputAtCaret(input, 'Review ;;amp', 'Review ;;amp'.length);
		await fireEvent.click(await screen.findByRole('option', { name: /garcon-amp/ }));
		await waitFor(() => expect(input.value).toBe('Review '));
		expect(await screen.findByRole('button', { name: 'Remove Script: garcon-amp' })).toBeTruthy();
		expect(onStartChat).not.toHaveBeenCalled();

		await waitFor(() =>
			expect(
				(screen.getByRole('button', { name: 'Start session' }) as HTMLButtonElement).disabled,
			).toBe(false),
		);
		await fireEvent.click(screen.getByRole('button', { name: 'Start session' }));
		await waitFor(() => expect(onStartChat).toHaveBeenCalledOnce());
		expect(onStartChat.mock.calls[0][0].orderedPreambleIds).toContain(scriptId);
	});

	it('keeps draft script chips usable by hand when project changes (projects only filter automatic)', async () => {
		stubMatchMedia(false);
		const onStartChat = vi.fn();
		const scriptId = '00000000-0000-4000-8000-000000000001';
		const input = await renderSubmittableForm(onStartChat, {
			preambleSnapshot: {
				revision: 1,
				preambles: [
					{
						...globalPreamble(scriptId, 'Script: garcon-amp', ''),
						script: 'example',
						snippetShortName: 'amp',
						scope: {
							type: 'project-paths',
							rules: [{ projectPath: '/workspace/project', includeNested: true }],
						},
					},
				],
			},
		});
		await fireEvent.input(input, { target: { value: '/s amp notes' } });
		await fireEvent.keyDown(input, { key: 'Enter' });
		await screen.findByRole('button', { name: 'Remove Script: garcon-amp' });
		expect(input.value).toBe('notes');

		await fireEvent.input(screen.getByRole('textbox', { name: 'Project Path' }), {
			target: { value: '/workspace/other' },
		});
		await waitFor(() =>
			expect(
				(screen.getByRole('textbox', { name: 'Project Path' }) as HTMLInputElement).value,
			).toBe('/workspace/other'),
		);
		expect(screen.getByRole('button', { name: 'Remove Script: garcon-amp' })).toBeTruthy();
		await waitFor(() =>
			expect(
				(screen.getByRole('button', { name: 'Start session' }) as HTMLButtonElement).disabled,
			).toBe(false),
		);
		await fireEvent.click(screen.getByRole('button', { name: 'Start session' }));
		await waitFor(() => expect(onStartChat).toHaveBeenCalledOnce());
		expect(onStartChat.mock.calls[0][0].projectPath).toBe('/workspace/other');
		expect(onStartChat.mock.calls[0][0].orderedPreambleIds).toContain(scriptId);
	});

	it('attaches a script alias from a loaded catalog as a draft chip without server expand', async () => {
		stubMatchMedia(false);
		const id = '00000000-0000-4000-8000-000000000001';
		await renderLoadedForm({
			preambleSnapshot: null,
			loadPreambles: async () => ({
				revision: 2,
				preambles: [{ ...globalPreamble(id, 'Script: garcon-amp', ''), script: 'example', snippetShortName: 'amp' }],
			}),
		});
		const input = screen.getByPlaceholderText('How can I help you today?') as HTMLTextAreaElement;
		await fireEvent.input(input, { target: { value: '/s amp' } });
		await fireEvent.keyDown(input, { key: 'Enter' });
		await screen.findByRole('button', { name: 'Remove Script: garcon-amp' });
		expect(input.value).toBe('');
		expect(snippetsApi.expandPreamble).not.toHaveBeenCalled();
	});

	it('inserts a named preamble into a new-chat draft', async () => {
		stubMatchMedia(false);
		const onStartChat = vi.fn();
		const messageInput = await renderSubmittableForm(onStartChat, {
			preambleSnapshot: {
				revision: 1,
				preambles: [
					{
						id: '00000000-0000-4000-8000-000000000001',
						enabled: false,
						title: 'Manual',
						snippetShortName: 'manual',
						content: 'Manual rules for {{chat_id}}',
						scope: { type: 'global' },
						agentIds: [],
						tagFilter: { mode: 'any', tags: [] },
						createdAt: '2026-01-01T00:00:00.000Z',
						updatedAt: '2026-01-01T00:00:00.000Z',
					},
				],
			},
		});
		await inputAtCaret(messageInput, 'Before ;;manual after', 'Before ;;manual'.length);
		await fireEvent.click(await screen.findByRole('option', { name: /manual/ }));

		await waitFor(() =>
			expect(messageInput.value).toBe(`Before Manual rules for ${PROSPECTIVE_CHAT_ID} after`),
		);
		expect(screen.queryByRole('textbox', { name: 'Arguments' })).toBeNull();
		expect(snippetsApi.expandPreamble).not.toHaveBeenCalled();
		expect(onStartChat).not.toHaveBeenCalled();
	});

	it('mints the prospective ID lazily and retains it with the draft on a new open request', async () => {
		stubMatchMedia(false);
		vi.mocked(clientChatId.createClientChatId)
			.mockReset()
			.mockReturnValueOnce(PROSPECTIVE_CHAT_ID)
			.mockReturnValueOnce(RESEEDED_CHAT_ID);
		vi.mocked(snippetsApi.expandPreamble).mockResolvedValueOnce({
			success: true,
			sourceId: '00000000-0000-4000-8000-0000000000a1',
			sourceUpdatedAt: '2026-01-01T00:00:00.000Z',
			contextExecutorId: 'local',
			contextProjectPath: '/workspace/project',
			expandedText: 'expanded prompt',
		});
		const onStartChat = vi.fn();
		const messageInput = await renderSubmittableForm(onStartChat);

		await fireEvent.input(messageInput, { target: { value: '/s review first' } });
		expect(clientChatId.createClientChatId).not.toHaveBeenCalled();
		await fireEvent.keyDown(messageInput, { key: 'Enter' });
		await waitFor(() => expect(messageInput.value).toBe('expanded prompt'));
		expect(clientChatId.createClientChatId).toHaveBeenCalledTimes(1);
		await fireEvent.input(messageInput, { target: { value: 'edited prompt' } });
		expect(clientChatId.createClientChatId).toHaveBeenCalledTimes(1);

		await fireEvent.click(screen.getByTestId('reseed-new-chat'));
		expect(clientChatId.createClientChatId).toHaveBeenCalledTimes(1);
		const replacementInput = screen.getByPlaceholderText('How can I help you today?');
		expect(replacementInput).toHaveProperty('value', 'edited prompt');
		await fireEvent.input(replacementInput, { target: { value: 'after reseed' } });
		await waitFor(() => {
			expect(
				(screen.getByRole('button', { name: 'Start session' }) as HTMLButtonElement).disabled,
			).toBe(false);
		});
		await fireEvent.keyDown(replacementInput, { key: 'Enter' });

		expect(clientChatId.createClientChatId).toHaveBeenCalledTimes(1);
		expect(onStartChat).toHaveBeenCalledWith(
			expect.objectContaining({ firstMessage: 'after reseed' }),
			PROSPECTIVE_CHAT_ID,
		);
	});

	it('cancels an in-flight expansion on a new open request', async () => {
		stubMatchMedia(false);
		vi.mocked(clientChatId.createClientChatId)
			.mockReset()
			.mockReturnValueOnce(PROSPECTIVE_CHAT_ID)
			.mockReturnValueOnce(RESEEDED_CHAT_ID);
		const pending = Promise.withResolvers<Awaited<ReturnType<typeof snippetsApi.expandPreamble>>>();
		vi.mocked(snippetsApi.expandPreamble).mockReturnValueOnce(pending.promise);
		const onStartChat = vi.fn();
		const messageInput = await renderSubmittableForm(onStartChat);
		await fireEvent.input(messageInput, { target: { value: '/s review stale ID' } });
		await fireEvent.keyDown(messageInput, { key: 'Enter' });
		await screen.findByRole('button', { name: 'Adding prompt...' });

		await fireEvent.click(screen.getByTestId('reseed-new-chat'));
		const replacementInput = screen.getByPlaceholderText<HTMLTextAreaElement>('How can I help you today?');
		await fireEvent.input(replacementInput, { target: { value: 'after reseed' } });
		pending.resolve({
			success: true,
			sourceId: '00000000-0000-4000-8000-0000000000a1',
			sourceUpdatedAt: '2026-01-01T00:00:00.000Z',
			contextExecutorId: 'local',
			contextProjectPath: '/workspace/project',
			expandedText: 'must not apply',
		});

		await pending.promise;
		await new Promise((resolve) => setTimeout(resolve, 0));
		expect(replacementInput.value).toBe('after reseed');
		await waitFor(() => {
			expect(
				(screen.getByRole('button', { name: 'Start session' }) as HTMLButtonElement).disabled,
			).toBe(false);
		});
		await fireEvent.keyDown(replacementInput, { key: 'Enter' });

		expect(snippetsApi.expandPreamble).toHaveBeenCalledWith(
			expect.objectContaining({
				context: expect.objectContaining({ chatId: PROSPECTIVE_CHAT_ID }),
			}),
			expect.objectContaining({ signal: expect.any(AbortSignal) }),
		);
		expect(onStartChat).toHaveBeenCalledWith(
			expect.objectContaining({ firstMessage: 'after reseed' }),
			RESEEDED_CHAT_ID,
		);
	});

	it('uses saved default for omitted or whitespace-only slash words and value for words', async () => {
		stubMatchMedia(false);
		vi.mocked(snippetsApi.expandPreamble).mockResolvedValue({
			success: true,
			sourceId: '00000000-0000-4000-8000-0000000000a1',
			sourceUpdatedAt: '2026-01-01T00:00:00.000Z',
			contextExecutorId: 'local',
			contextProjectPath: '/workspace/project',
			expandedText: 'expanded',
		});
		const messageInput = await renderSubmittableForm(vi.fn());

		await fireEvent.input(messageInput, { target: { value: '/s review' } });
		await fireEvent.keyDown(messageInput, { key: 'Enter' });
		await waitFor(() => expect(messageInput.value).toBe('expanded'));
		await fireEvent.input(messageInput, { target: { value: '/s review ' } });
		await fireEvent.keyDown(messageInput, { key: 'Enter' });
		await waitFor(() => expect(messageInput.value).toBe('expanded'));
		await fireEvent.input(messageInput, { target: { value: '/s review extra' } });
		await fireEvent.keyDown(messageInput, { key: 'Enter' });
		await waitFor(() => expect(snippetsApi.expandPreamble).toHaveBeenCalledTimes(3));

		for (const n of [1, 2]) {
			expect(snippetsApi.expandPreamble).toHaveBeenNthCalledWith(
				n,
				expect.objectContaining({ arguments: { type: 'default' } }),
				expect.objectContaining({ signal: expect.any(AbortSignal) }),
			);
		}
		expect(snippetsApi.expandPreamble).toHaveBeenNthCalledWith(
			3,
			expect.objectContaining({ arguments: { type: 'value', value: 'extra' } }),
			expect.objectContaining({ signal: expect.any(AbortSignal) }),
		);
	});

	it('opens from an inline trigger and replaces the captured span in the first message', async () => {
		stubMatchMedia(false);
		vi.mocked(snippetsApi.expandPreamble).mockResolvedValueOnce({
			success: true,
			sourceId: '00000000-0000-4000-8000-0000000000a1',
			sourceUpdatedAt: '2026-01-01T00:00:00.000Z',
			contextExecutorId: 'local',
			contextProjectPath: '/workspace/project',
			expandedText: 'EXPANDED',
		});
		const onStartChat = vi.fn();
		const messageInput = await renderSubmittableForm(onStartChat, {
			snippetTemplate: 'Expanded {{project_path}}',
		});
		const source = 'Before ;;review after';

		await inputAtCaret(messageInput, source, 'Before ;;review'.length);
		const search = (await screen.findByRole('combobox', {
			name: 'Search',
		})) as HTMLInputElement;
		expect(search.value).toBe('review');
		await fireEvent.click(screen.getByRole('option', { name: /\breview\b/i }));

		await waitFor(() => expect(messageInput.value).toBe('Before EXPANDED after'));
		expect(messageInput.selectionStart).toBe('Before EXPANDED'.length);
		expect(onStartChat).not.toHaveBeenCalled();
		expect(snippetsApi.expandPreamble).toHaveBeenCalledWith(
			{
				id: expect.any(String),
				arguments: { type: 'value', value: '' },
				context: {
					type: 'new-chat',
					executorId: 'local',
					chatId: PROSPECTIVE_CHAT_ID,
					projectPath: '/workspace/project',
				},
			},
			expect.objectContaining({ signal: expect.any(AbortSignal) }),
		);
	});

	it.each(['conversation', 'literal'] as const)(
		'inserts an explicit prompt into a new %s draft',
		async (executionPolicy) => {
			stubMatchMedia(false);
			vi.mocked(snippetsApi.expandPreamble).mockResolvedValueOnce({
				success: true,
				sourceId: '00000000-0000-4000-8000-0000000000a1',
				sourceUpdatedAt: '2026-01-01T00:00:00.000Z',
				contextExecutorId: 'local',
				contextProjectPath: '/workspace/project',
				expandedText: 'EXPANDED',
			});
			const messageInput = await renderSubmittableForm(vi.fn(), {
				snippetDefaultArguments: 'saved default',
				executionPolicy,
			});
			await fireEvent.input(messageInput, { target: { value: 'Before replace after' } });
			messageInput.setSelectionRange(7, 14);
			await openInsertWindow(
				executionPolicy === 'conversation' ? 'Add to message' : 'Add a prompt',
			);
			await fireEvent.click(await screen.findByRole('option', { name: /\breview\b/i }));
			const argumentsInput = (await screen.findByRole('textbox', {
				name: 'Arguments',
			})) as HTMLInputElement;
			expect(argumentsInput.value).toBe('saved default');
			await fireEvent.keyDown(argumentsInput, { key: 'Enter' });

			await waitFor(() => expect(messageInput.value).toBe('Before EXPANDED after'));
			expect(snippetsApi.expandPreamble).toHaveBeenCalledWith(
				expect.objectContaining({
					id: expect.any(String),
					arguments: { type: 'value', value: 'saved default' },
				}),
				expect.objectContaining({ signal: expect.any(AbortSignal) }),
			);
		},
	);

	it('preserves the invocation and reports a failed expansion', async () => {
		stubMatchMedia(false);
		vi.mocked(snippetsApi.expandPreamble).mockRejectedValueOnce(new Error('server unavailable'));
		const onStartChat = vi.fn();
		const messageInput = await renderSubmittableForm(onStartChat);
		await fireEvent.input(messageInput, { target: { value: '/s review keep this' } });

		await fireEvent.keyDown(messageInput, { key: 'Enter' });

		await screen.findByText('Could not add prompt: server unavailable');
		expect(messageInput.value).toBe('/s review keep this');
		expect(messageInput.readOnly).toBe(false);
		expect(onStartChat).not.toHaveBeenCalled();
	});

	it.each([
		['sourceId', { sourceId: '00000000-0000-4000-8000-0000000000ff' }],
		['sourceUpdatedAt', { sourceUpdatedAt: '2026-01-02T00:00:00.000Z' }],
	])(
		'rejects a menu expansion when the response %s differs from selection',
		async (field, identity) => {
			stubMatchMedia(false);
			vi.mocked(snippetsApi.expandPreamble).mockResolvedValueOnce({
				success: true,
				sourceId: '00000000-0000-4000-8000-0000000000a1',
				sourceUpdatedAt: '2026-01-01T00:00:00.000Z',
				...identity,
				contextExecutorId: 'local',
				contextProjectPath: '/workspace/project',
				expandedText: 'must not apply',
			});
			const onStartChat = vi.fn();
			const messageInput = await renderSubmittableForm(onStartChat);
			await fireEvent.input(messageInput, { target: { value: 'Keep this draft' } });
			await openInsertWindow('Add to message');
			await fireEvent.click(await screen.findByRole('option', { name: /\breview\b/i }));
			const argumentsInput = await screen.findByRole('textbox', { name: 'Arguments' });
			await fireEvent.input(argumentsInput, { target: { value: 'new chat draft' } });
			await fireEvent.keyDown(argumentsInput, { key: 'Enter' });
			await screen.findByText('That prompt changed. Select it again.');
			expect(messageInput.value).toBe('Keep this draft');
			expect(onStartChat).not.toHaveBeenCalled();
		},
	);

	it('rejects a menu expansion when the selected snippet was edited in place', async () => {
		stubMatchMedia(false);
		vi.mocked(snippetsApi.expandPreamble).mockResolvedValueOnce({
			success: true,
			sourceId: '00000000-0000-4000-8000-0000000000a1',
			sourceUpdatedAt: '2026-01-02T00:00:00.000Z',
			contextExecutorId: 'local',
			contextProjectPath: '/workspace/project',
			expandedText: 'must not apply',
		});
		const onStartChat = vi.fn();
		const messageInput = await renderSubmittableForm(onStartChat);
		await fireEvent.input(messageInput, { target: { value: 'Keep this draft' } });
		await openInsertWindow('Add to message');
		await fireEvent.click(await screen.findByRole('option', { name: /\breview\b/i }));
		const argumentsInput = await screen.findByRole('textbox', { name: 'Arguments' });
		await fireEvent.input(argumentsInput, { target: { value: 'new chat draft' } });
		await fireEvent.keyDown(argumentsInput, { key: 'Enter' });

		await screen.findByText('That prompt changed. Select it again.');
		await waitFor(() => expect(screen.getByTestId('snippet-load-count').textContent).toBe('1'));
		expect(messageInput.value).toBe('Keep this draft');
		expect(onStartChat).not.toHaveBeenCalled();
	});

	it('explains and keeps draft when server fallback needs a missing project path', async () => {
		stubMatchMedia(false);
		const onStartChat = vi.fn();
		const messageInput = await renderSubmittableForm(onStartChat);
		await fireEvent.input(messageInput, { target: { value: 'Keep this draft' } });
		await fireEvent.input(screen.getByRole('textbox', { name: 'Project Path' }), {
			target: { value: '   ' },
		});
		await openInsertWindow('Add to message');
		await screen.findByText('Set a project path to add prompts');
		await fireEvent.click(screen.getByRole('option', { name: /\breview\b/i }));
		const args = await screen.findByRole('textbox', { name: 'Arguments' });
		await fireEvent.keyDown(args, { key: 'Enter' });

		await screen.findByText('Project path is required.');
		expect(snippetsApi.expandPreamble).not.toHaveBeenCalled();
		expect(messageInput.value).toBe('Keep this draft');
		expect(onStartChat).not.toHaveBeenCalled();
	});

	it('keeps the focused composer action when path validation finishes', async () => {
		stubMatchMedia(false);
		await renderSubmittableForm(vi.fn());
		const validation = Promise.withResolvers<ValidateStartResponse>();
		validate.mockClear().mockReturnValueOnce(validation.promise);
		await fireEvent.input(screen.getByRole('textbox', { name: 'Project Path' }), {
			target: { value: '/workspace/next' },
		});
		await waitFor(() => expect(validate).toHaveBeenCalled());
		await fireEvent.click(screen.getByRole('button', { name: 'Add to message' }));
		const snippets = await screen.findByRole('menuitem', { name: /Add to message/ });
		snippets.focus();
		validation.resolve({ valid: true, isGitRepo: false });
		await waitFor(() =>
			expect(screen.getByRole('button', { name: 'Start session' })).toHaveProperty('disabled', false),
		);
		expect(document.activeElement).toBe(snippets);
	});

	it('does not let late path validation steal focus from argument entry', async () => {
		stubMatchMedia(false);
		const onStartChat = vi.fn();
		await renderSubmittableForm(onStartChat);
		const pendingValidation = Promise.withResolvers<ValidateStartResponse>();
		const validationCallCount = validate.mock.calls.length;
		validate.mockReturnValueOnce(pendingValidation.promise);
		await fireEvent.input(screen.getByRole('textbox', { name: 'Project Path' }), {
			target: { value: '/workspace/next' },
		});
		await openInsertWindow('Add to message');
		await fireEvent.click(await screen.findByRole('option', { name: /\breview\b/i }));
		const argumentsInput = await screen.findByRole('textbox', { name: 'Arguments' });
		await waitFor(() =>
			expect(validate).toHaveBeenCalledTimes(validationCallCount + 1),
		);

		pendingValidation.resolve({ valid: true, isGitRepo: false });
		await pendingValidation.promise;
		await new Promise((resolve) => setTimeout(resolve, 0));
		await waitFor(() => expect(document.activeElement).toBe(argumentsInput));
		expect(screen.getByRole('textbox', { name: 'Arguments' })).toBeTruthy();
	});

	it('cancels a pending snippet when the execution policy becomes literal', async () => {
		stubMatchMedia(false);
		const pending = Promise.withResolvers<Awaited<ReturnType<typeof snippetsApi.expandPreamble>>>();
		vi.mocked(snippetsApi.expandPreamble).mockReturnValueOnce(pending.promise);
		validate.mockResolvedValue({ valid: true, isGitRepo: false });
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(
			makeRemoteSettingsSnapshot({ paths: { recentProjectPaths: ['/workspace/project'] } }),
		);
		const { rerender } = render(NewChatFormTestHost);
		await waitFor(() => expect(screen.queryByRole('status', { name: 'Loading chat defaults...' })).toBeNull());
		const input = screen.getByPlaceholderText<HTMLTextAreaElement>('How can I help you today?');
		await fireEvent.input(input, { target: { value: '/s review source' } });
		await waitFor(() =>
			expect(
				screen.getByRole<HTMLButtonElement>('button', { name: 'Start session' }).disabled,
			).toBe(false),
		);
		await fireEvent.keyDown(input, { key: 'Enter' });
		await waitFor(() => expect(snippetsApi.expandPreamble).toHaveBeenCalledOnce());
		await rerender({ executionPolicy: 'literal' });
		await waitFor(() =>
			expect(vi.mocked(snippetsApi.expandPreamble).mock.calls[0][1]?.signal?.aborted).toBe(true),
		);
		pending.resolve({
			success: true,
			sourceId: '00000000-0000-4000-8000-0000000000a1',
			sourceUpdatedAt: '2026-01-01T00:00:00.000Z',
			contextExecutorId: 'local',
			contextProjectPath: '/workspace/project',
			expandedText: 'Must not apply',
		});
		await pending.promise;
		expect(input.value).toBe('/s review source');
	});

	it('keeps a pending expansion when the catalog changes without changing the execution policy', async () => {
		stubMatchMedia(false);
		const catalog = new ModelCatalogStore();
		const models: ModelOption[] = [{ value: 'opus', label: 'Opus' }];
		catalog.agentMetadata = { claude: nativeCatalogAgent('claude', models) };
		catalog.agentModels = { claude: models };
		catalog.lastValidatedAt = Date.now();
		const pending = Promise.withResolvers<Awaited<ReturnType<typeof snippetsApi.expandPreamble>>>();
		vi.mocked(snippetsApi.expandPreamble).mockReturnValueOnce(pending.promise);
		await renderLoadedForm({ catalog });
		const input = screen.getByPlaceholderText<HTMLTextAreaElement>('How can I help you today?');
		await fireEvent.input(input, { target: { value: '/s review keep' } });
		await waitFor(() => {
			expect(
				(screen.getByRole('button', { name: 'Start session' }) as HTMLButtonElement).disabled,
			).toBe(false);
		});
		await fireEvent.keyDown(input, { key: 'Enter' });
		await screen.findByRole('button', { name: 'Adding prompt...' });
		const options = vi.mocked(snippetsApi.expandPreamble).mock.calls[0]?.[1];

		catalog.agentMetadata = { claude: { ...catalog.agentMetadata.claude! } };
		await tick();
		await new Promise((resolve) => setTimeout(resolve, 0));

		expect(options?.signal?.aborted).toBe(false);
		pending.resolve({
			success: true,
			sourceId: '00000000-0000-4000-8000-0000000000a1',
			sourceUpdatedAt: '2026-01-01T00:00:00.000Z',
			contextExecutorId: 'local',
			contextProjectPath: '/workspace/project',
			expandedText: 'expanded prompt',
		});
		await waitFor(() => expect(input.value).toBe('expanded prompt'));
	});

	it.each(['conversation', 'literal'] as const)('blocks unsupported attachments regardless of input policy: %s', async (executionPolicy) => {
		const source = 'printf command';
		stubMatchMedia(false);
		validate.mockResolvedValue({ valid: true, isGitRepo: false });
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(
			makeRemoteSettingsSnapshot({ paths: { recentProjectPaths: ['/workspace/project'] } }),
		);
		const onStartChat = vi.fn();
		const { container, rerender } = render(NewChatFormTestHost, { onStartChat });
		const input = screen.getByPlaceholderText<HTMLTextAreaElement>('How can I help you today?');
		await fireEvent.input(input, { target: { value: source } });
		await fireEvent.change(container.querySelector('input[type="file"]')!, {
			target: { files: [new File(['notes'], 'notes.pdf', { type: 'application/pdf' })] },
		});
		const send = screen.getByRole<HTMLButtonElement>('button', { name: 'Start session' });
		await waitFor(() => expect(send.disabled).toBe(false));
		await rerender({ executionPolicy });
		expect(send.disabled).toBe(false);
		expect(screen.queryByText(/Remove attachments before submitting/)).toBeNull();
		await rerender({ executionPolicy, supportsImages: false, fileAttachmentMimeTypes: [] });
		expect(await screen.findByText(/Remove attachments before submitting/)).toBeTruthy();
		expect(send.disabled).toBe(true);
		await fireEvent.click(send);
		await fireEvent.keyDown(input, { key: 'Enter' });
		await fireEvent.keyDown(input, { key: 'Enter', ctrlKey: true });
		expect(onStartChat).not.toHaveBeenCalled();
		await fireEvent.click(screen.getByRole('button', { name: 'Remove attachment notes.pdf' }));
		expect(send.disabled).toBe(!source);
		expect(screen.queryByText(/Remove attachments before submitting/)).toBeNull();
	});

	it('does not apply a pending expansion after the project path changes', async () => {
		stubMatchMedia(false);
		const pending = Promise.withResolvers<Awaited<ReturnType<typeof snippetsApi.expandPreamble>>>();
		vi.mocked(snippetsApi.expandPreamble).mockReturnValueOnce(pending.promise);
		const onStartChat = vi.fn();
		const messageInput = await renderSubmittableForm(onStartChat);
		await fireEvent.input(messageInput, { target: { value: '/s review old path' } });
		await fireEvent.keyDown(messageInput, { key: 'Enter' });
		await screen.findByRole('button', { name: 'Adding prompt...' });

		const pathInput = screen.getByRole('textbox', { name: 'Project Path' });
		await fireEvent.input(pathInput, { target: { value: '/workspace/other' } });
		pending.resolve({
			success: true,
			sourceId: '00000000-0000-4000-8000-0000000000a1',
			sourceUpdatedAt: '2026-01-01T00:00:00.000Z',
			contextExecutorId: 'local',
			contextProjectPath: '/workspace/project',
			expandedText: 'must not apply',
		});

		await pending.promise;
		await new Promise((resolve) => setTimeout(resolve, 0));
		expect(messageInput.value).toBe('/s review old path');
		expect(onStartChat).not.toHaveBeenCalled();
	});

	it('cancels pending New Chat insert on Close click and ignores late answer', async () => {
		stubMatchMedia(false);
		const onStartChat = vi.fn();
		let resolveExpand!: (value: Awaited<ReturnType<typeof snippetsApi.expandPreamble>>) => void;
		vi.mocked(snippetsApi.expandPreamble).mockImplementationOnce(() => new Promise((resolve) => { resolveExpand = resolve; }));
		const messageInput = await renderSubmittableForm(onStartChat);
		await fireEvent.input(messageInput, { target: { value: 'Keep new draft' } });
		await openInsertWindow('Add to message');
		await fireEvent.click(await screen.findByRole('option', { name: /\breview\b/i }));
		const args = (await screen.findByRole('textbox', { name: 'Arguments' })) as HTMLTextAreaElement;
		await fireEvent.input(args, { target: { value: 'later' } });
		await fireEvent.keyDown(args, { key: 'Enter' });
		await waitFor(() => expect((screen.getByRole('button', { name: 'Add' }) as HTMLButtonElement).disabled).toBe(true));

		await fireEvent.click(within(screen.getByRole('dialog')).getByRole('button', { name: 'Close' }));
		await waitFor(() => expect(screen.queryByRole('textbox', { name: 'Arguments' })).toBeNull());
		expect(messageInput.value).toBe('Keep new draft');

		resolveExpand({
			success: true, sourceId: '00000000-0000-4000-8000-0000000000a1', sourceUpdatedAt: '2026-01-01T00:00:00.000Z',
			contextExecutorId: 'local', contextProjectPath: '/workspace/project', expandedText: 'LATE NEW CHAT TEXT',
		});
		await settled();
		expect(messageInput.value).toBe('Keep new draft');
	});

	it('keeps typed arguments and place until a pending insert succeeds', async () => {
		stubMatchMedia(false);
		const pending = Promise.withResolvers<Awaited<ReturnType<typeof snippetsApi.expandPreamble>>>();
		vi.mocked(snippetsApi.expandPreamble).mockReturnValueOnce(pending.promise);
		const onStartChat = vi.fn();
		const messageInput = await renderSubmittableForm(onStartChat);
		await fireEvent.input(messageInput, { target: { value: 'Keep this draft' } });
		await openInsertWindow('Add to message');
		await fireEvent.click(await screen.findByRole('option', { name: /\breview\b/i }));
		const argumentsInput = (await screen.findByRole('textbox', {
			name: 'Arguments',
		})) as HTMLTextAreaElement;
		await fireEvent.input(argumentsInput, { target: { value: 'details' } });
		await fireEvent.keyDown(argumentsInput, { key: 'Enter' });

		await waitFor(() =>
			expect((screen.getByRole('button', { name: 'Add' }) as HTMLButtonElement).disabled).toBe(
				true,
			),
		);
		expect((screen.getByRole('textbox', { name: 'Arguments' }) as HTMLTextAreaElement).value).toBe(
			'details',
		);
		expect(messageInput.value).toBe('Keep this draft');
		expect(onStartChat).not.toHaveBeenCalled();

		pending.resolve({
			success: true,
			sourceId: '00000000-0000-4000-8000-0000000000a1',
			sourceUpdatedAt: '2026-01-01T00:00:00.000Z',
			contextExecutorId: 'local',
			contextProjectPath: '/workspace/project',
			expandedText: 'Review details',
		});
		await pending.promise;
		await waitFor(() => expect(screen.queryByRole('textbox', { name: 'Arguments' })).toBeNull());
		expect(messageInput.value).toContain('Review details');
	});

	it('accepts a pasted image and cancels a pending expansion', async () => {
		stubMatchMedia(false);
		const pending = Promise.withResolvers<Awaited<ReturnType<typeof snippetsApi.expandPreamble>>>();
		vi.mocked(snippetsApi.expandPreamble).mockReturnValueOnce(pending.promise);
		const onStartChat = vi.fn();
		const messageInput = await renderSubmittableForm(onStartChat);
		await fireEvent.input(messageInput, { target: { value: 'Keep this draft' } });
		await openInsertWindow('Add to message');
		await fireEvent.click(await screen.findByRole('option', { name: /\breview\b/i }));
		const argumentsInput = await screen.findByRole('textbox', { name: 'Arguments' });
		await fireEvent.input(argumentsInput, { target: { value: 'cancellable' } });
		await fireEvent.keyDown(argumentsInput, { key: 'Enter' });
		await screen.findByRole('button', { name: 'Adding prompt...' });

		const attachment = new File(['image'], 'pasted.png', { type: 'image/png' });
		await fireEvent.paste(messageInput, {
			clipboardData: {
				items: [{ kind: 'file', type: 'image/png', getAsFile: () => attachment }],
			},
		});

		expect(screen.getByRole('button', { name: 'Remove attachment pasted.png' })).toBeTruthy();
		expect(
			document
				.querySelector('[data-slot="composer-attachment-preview"]')
				?.classList.contains('rounded-lg'),
		).toBe(true);
		const expansionOptions = vi.mocked(snippetsApi.expandPreamble).mock.calls[0]?.[1];
		expect(expansionOptions?.signal?.aborted).toBe(true);
		pending.resolve({
			success: true,
			sourceId: '00000000-0000-4000-8000-0000000000a1',
			sourceUpdatedAt: '2026-01-01T00:00:00.000Z',
			contextExecutorId: 'local',
			contextProjectPath: '/workspace/project',
			expandedText: 'must not apply',
		});

		await pending.promise;
		await new Promise((resolve) => setTimeout(resolve, 0));
		expect(messageInput.value).toBe('Keep this draft');
		expect(onStartChat).not.toHaveBeenCalled();
	});

	it('ignores an unsupported pasted image without cancelling a pending expansion', async () => {
		stubMatchMedia(false);
		const pending = Promise.withResolvers<Awaited<ReturnType<typeof snippetsApi.expandPreamble>>>();
		vi.mocked(snippetsApi.expandPreamble).mockReturnValueOnce(pending.promise);
		const onStartChat = vi.fn();
		const messageInput = await renderSubmittableForm(onStartChat, { supportsImages: false });
		await fireEvent.input(messageInput, { target: { value: 'Keep this draft' } });
		await openInsertWindow('Add to message');
		await fireEvent.click(await screen.findByRole('option', { name: /\breview\b/i }));
		const argumentsInput = await screen.findByRole('textbox', { name: 'Arguments' });
		await fireEvent.input(argumentsInput, { target: { value: 'still running' } });
		await fireEvent.keyDown(argumentsInput, { key: 'Enter' });
		await screen.findByRole('button', { name: 'Adding prompt...' });

		const attachment = new File(['image'], 'unsupported.png', { type: 'image/png' });
		await fireEvent.paste(messageInput, {
			clipboardData: {
				items: [{ kind: 'file', type: 'image/png', getAsFile: () => attachment }],
			},
		});

		expect(screen.queryByRole('button', { name: 'Remove attachment unsupported.png' })).toBeNull();
		const expansionOptions = vi.mocked(snippetsApi.expandPreamble).mock.calls[0]?.[1];
		expect(expansionOptions?.signal?.aborted).toBe(false);
		pending.resolve({
			success: true,
			sourceId: '00000000-0000-4000-8000-0000000000a1',
			sourceUpdatedAt: '2026-01-01T00:00:00.000Z',
			contextExecutorId: 'local',
			contextProjectPath: '/workspace/project',
			expandedText: 'expansion still applies',
		});

		await pending.promise;
		await waitFor(() => expect(messageInput.value).toContain('expansion still applies'));
		expect(onStartChat).not.toHaveBeenCalled();
	});

	it('lets another form control cancel a pending expansion with Escape', async () => {
		stubMatchMedia(false);
		const pending = Promise.withResolvers<Awaited<ReturnType<typeof snippetsApi.expandPreamble>>>();
		vi.mocked(snippetsApi.expandPreamble).mockReturnValueOnce(pending.promise);
		const onStartChat = vi.fn();
		const messageInput = await renderSubmittableForm(onStartChat);
		await fireEvent.input(messageInput, { target: { value: '/s review cancel this' } });
		await fireEvent.keyDown(messageInput, { key: 'Enter' });
		await screen.findByRole('button', { name: 'Adding prompt...' });

		const permissionButton = screen.getByRole('button', { name: 'Permission mode: Default' });
		expect(permissionButton).toBeTruthy();
		if (!permissionButton) throw new Error('Missing permission control');
		permissionButton.focus();
		await fireEvent.keyDown(permissionButton, { key: 'Escape' });

		expect(messageInput.value).toBe('/s review cancel this');
		expect(messageInput.readOnly).toBe(false);
		expect(onStartChat).not.toHaveBeenCalled();
		pending.resolve({
			success: true,
			sourceId: '00000000-0000-4000-8000-0000000000a1',
			sourceUpdatedAt: '2026-01-01T00:00:00.000Z',
			contextExecutorId: 'local',
			contextProjectPath: '/workspace/project',
			expandedText: 'must not apply',
		});

		await pending.promise;
		await new Promise((resolve) => setTimeout(resolve, 0));
		expect(messageInput.value).toBe('/s review cancel this');
	});

	it('expands eligible palette and slash snippets locally using the prospective chat ID', async () => {
		stubMatchMedia(false);
		vi.mocked(clientChatId.createClientChatId)
			.mockReset()
			.mockReturnValueOnce(PROSPECTIVE_CHAT_ID)
			.mockReturnValueOnce(RESEEDED_CHAT_ID);
		const onStartChat = vi.fn();
		const messageInput = await renderSubmittableForm(onStartChat, {
			snippetTemplate: 'Draft {{arguments}} for {{chat_id}}',
			snippetDefaultArguments: 'plan',
		});
		await inputAtCaret(messageInput, ';;review', 8);
		await fireEvent.click(await screen.findByRole('option', { name: /\breview\b/i }));
		await fireEvent.keyDown(await screen.findByRole('textbox', { name: 'Arguments' }), {
			key: 'Enter',
		});

		await waitFor(() =>
			expect(messageInput.value).toBe(`Draft plan for ${PROSPECTIVE_CHAT_ID}`),
		);
		await fireEvent.input(messageInput, { target: { value: '/s review next' } });
		await fireEvent.keyDown(messageInput, { key: 'Enter' });

		await waitFor(() =>
			expect(messageInput.value).toBe(`Draft next for ${PROSPECTIVE_CHAT_ID}`),
		);
		await fireEvent.keyDown(messageInput, { key: 'Enter' });

		expect(clientChatId.createClientChatId).toHaveBeenCalledTimes(1);
		expect(snippetsApi.expandPreamble).not.toHaveBeenCalled();
		expect(onStartChat).toHaveBeenCalledWith(
			expect.objectContaining({ firstMessage: `Draft next for ${PROSPECTIVE_CHAT_ID}` }),
			PROSPECTIVE_CHAT_ID,
		);
	});

	it.each(['click', 'Enter'] as const)(
		'starts from an attachment without a prompt by %s',
		async (submitBy) => {
			stubMatchMedia(false);
			const onStartChat = vi.fn();
			const { container } = await renderLoadedForm({ onStartChat });
			const image = new File(['image'], 'shot.png', { type: 'image/png' });
			const fileInput = container.querySelector<HTMLInputElement>('input[type="file"]')!;
			await fireEvent.change(fileInput, { target: { files: [image] } });

			const start = screen.getByRole<HTMLButtonElement>('button', { name: 'Start session' });
			await waitFor(() => expect(start.disabled).toBe(false));
			expect(screen.getByRole('button', { name: 'Remove attachment shot.png' })).toBeTruthy();
			expect(fileInput.value).toBe('');
			if (submitBy === 'click') await fireEvent.click(start);
			else {
				await fireEvent.keyDown(screen.getByPlaceholderText('How can I help you today?'), {
					key: 'Enter',
				});
			}
			expect(onStartChat).toHaveBeenCalledExactlyOnceWith(
				expect.objectContaining({ firstMessage: '', initialImages: [image] }),
				PROSPECTIVE_CHAT_ID,
			);
		},
	);

	it('ignores files picked while a snippet expansion is pending', async () => {
		stubMatchMedia(false);
		const pending = Promise.withResolvers<Awaited<ReturnType<typeof snippetsApi.expandPreamble>>>();
		vi.mocked(snippetsApi.expandPreamble).mockReturnValueOnce(pending.promise);
		const onStartChat = vi.fn();
		const messageInput = await renderSubmittableForm(onStartChat);
		await fireEvent.input(messageInput, { target: { value: '/s review keep' } });
		await fireEvent.keyDown(messageInput, { key: 'Enter' });
		const start = await screen.findByRole<HTMLButtonElement>('button', {
			name: 'Adding prompt...',
		});
		const fileInput = document.querySelector<HTMLInputElement>('input[type="file"]')!;
		expect(fileInput.disabled).toBe(true);

		await fireEvent.change(fileInput, {
			target: { files: [new File(['image'], 'late.png', { type: 'image/png' })] },
		});
		expect(screen.queryByRole('button', { name: 'Remove attachment late.png' })).toBeNull();
		pending.resolve({
			success: true,
			sourceId: '00000000-0000-4000-8000-0000000000a1',
			sourceUpdatedAt: '2026-01-01T00:00:00.000Z',
			contextExecutorId: 'local',
			contextProjectPath: '/workspace/project',
			expandedText: 'expanded prompt',
		});
		await waitFor(() => expect(messageInput.value).toBe('expanded prompt'));
		await waitFor(() => expect(start.disabled).toBe(false));
		expect(screen.queryByRole('button', { name: 'Remove attachment late.png' })).toBeNull();
	});

	it('keeps the draft when the project path stops being valid before Start', async () => {
		stubMatchMedia(false);
		const onStartChat = vi.fn();
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValue(
			makeRemoteSettingsSnapshot({ paths: { recentProjectPaths: ['/workspace/project'] } }),
		);
		try {
			const messageInput = await renderSubmittableForm(onStartChat);
			validate.mockResolvedValue({ valid: false, errorCode: 'path_not_found' });
			await fireEvent.input(screen.getByRole('textbox', { name: 'Project Path' }), {
				target: { value: '/workspace/removed' },
			});
			await screen.findByText('Path does not exist.');
			const start = screen.getByRole<HTMLButtonElement>('button', { name: 'Start session' });
			expect(start.disabled).toBe(true);
			await fireEvent.click(start);
			expect(await fireEvent.keyDown(messageInput, { key: 'Enter' })).toBe(false);
			expect(onStartChat).not.toHaveBeenCalled();
			expect(messageInput).toHaveProperty('value', 'first line');
			expect(document.activeElement).toBe(messageInput);

			await fireEvent.click(screen.getByTestId('reseed-new-chat'));
			await waitFor(() => {
				expect(screen.getByPlaceholderText('How can I help you today?')).toHaveProperty(
					'value',
					'first line',
				);
			});
		} finally {
			vi.mocked(settingsApi.getRemoteSettings).mockReset();
		}
	});

	it.each([
		{ keys: 'Enter', event: {}, submits: false },
		{ keys: 'Shift+Enter', event: { shiftKey: true }, submits: true },
	])('under the Shift+Enter setting $keys submits: $submits', async ({ event, submits }) => {
		stubMatchMedia(false);
		const onStartChat = vi.fn();
		const messageInput = await renderSubmittableForm(onStartChat, { sendByShiftEnter: true });

		const notPrevented = await fireEvent.keyDown(messageInput, { key: 'Enter', ...event });

		expect(onStartChat).toHaveBeenCalledTimes(submits ? 1 : 0);
		expect(notPrevented).toBe(!submits);
	});

	it('blocks Start and explains when the selected executor goes offline, then recovers', async () => {
		stubMatchMedia(false);
		validate.mockResolvedValue({ valid: true, isGitRepo: false });
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(
			makeRemoteSettingsSnapshot({
				paths: {
					recentProjectPaths: ['/local-project'],
					pinnedProjectPaths: ['/local-project'],
					byExecutor: { [remoteExecutor.id]: { recentPaths: [], pinnedPaths: ['/worker/pin'] } },
				},
			}),
		);
		let executors!: ExecutorsStore;
		const onStartChat = vi.fn();
		render(NewChatFormTestHost, {
			executorSnapshots: [localExecutor, remoteExecutor],
			onExecutors: (store) => {
				executors = store;
			},
			onStartChat,
		});
		const prompt = await screen.findByPlaceholderText<HTMLTextAreaElement>(
			'How can I help you today?',
		);
		await fireEvent.input(prompt, { target: { value: 'Synthetic remote prompt' } });
		await waitFor(() =>
			expect(screen.getByRole('button', { name: 'Other executors…' })).toBeTruthy(),
		);
		await fireEvent.click(screen.getByRole('button', { name: 'Other executors…' }));
		await fireEvent.click(await screen.findByRole('button', { name: 'Worker: /worker/pin' }));
		const start = screen.getByRole<HTMLButtonElement>('button', { name: 'Start session' });
		await waitFor(() => {
			expect(validate).toHaveBeenLastCalledWith('/worker/pin', { signal: expect.any(AbortSignal), executorId: remoteExecutor.id });
			expect(start.disabled).toBe(false);
		});
		expect(screen.queryByText('Executor is unavailable')).toBeNull();

		executors.applySnapshot([localExecutor, { ...remoteExecutor, availability: 'offline' }]);
		await waitFor(() => expect(start.disabled).toBe(true));
		expect(await screen.findByText('Executor is unavailable')).toBeTruthy();
		await fireEvent.click(start);
		expect(await fireEvent.keyDown(prompt, { key: 'Enter' })).toBe(false);
		expect(onStartChat).not.toHaveBeenCalled();
		expect(prompt).toHaveProperty('value', 'Synthetic remote prompt');

		executors.applySnapshot([localExecutor, remoteExecutor]);
		await waitFor(() => expect(start.disabled).toBe(false));
		expect(screen.queryByText('Executor is unavailable')).toBeNull();
		await fireEvent.click(start);
		expect(onStartChat).toHaveBeenCalledExactlyOnceWith(
			expect.objectContaining({
				executorId: remoteExecutor.id,
				projectPath: '/worker/pin',
				firstMessage: 'Synthetic remote prompt',
			}),
			PROSPECTIVE_CHAT_ID,
		);
	});

	it('closes the file browser when the executor changes', async () => {
		stubMatchMedia(false);
		validate.mockResolvedValue({ valid: true, isGitRepo: false });
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(makeRemoteSettingsSnapshot());
		render(NewChatFormTestHost, {
			executorSnapshots: [
				localExecutor,
				{
					...remoteExecutor,
					executorServices: localExecutor.executorServices,
				},
			],
		});
		const pathInput = await screen.findByRole('textbox', { name: 'Project Path' });
		await waitFor(() =>
			expect(screen.queryByRole('status', { name: 'Loading chat defaults...' })).toBeNull(),
		);
		await fireEvent.focus(pathInput);
		await screen.findByRole('dialog', { name: 'Select Directory' });

		await fireEvent.click(screen.getByRole('button', { name: 'Executor: Local' }));
		await fireEvent.click(await screen.findByRole('menuitemradio', { name: 'Worker' }));

		await waitFor(() => {
			expect(screen.queryByRole('dialog', { name: 'Select Directory' })).toBeNull();
		});
		expect(screen.getByRole('button', { name: 'Executor: Worker' })).toBeTruthy();
	});

	it('returns focus from the project path field to the prompt on Enter', async () => {
		stubMatchMedia(false);
		const messageInput = await renderSubmittableForm(vi.fn());
		const pathInput = screen.getByRole('textbox', { name: 'Project Path' });
		pathInput.focus();
		expect(document.activeElement).toBe(pathInput);

		await fireEvent.keyDown(pathInput, { key: 'Enter' });

		expect(document.activeElement).toBe(messageInput);
	});

	it('closes the snippet palette when the project path changes', async () => {
		stubMatchMedia(false);
		const messageInput = await renderSubmittableForm(vi.fn());
		await inputAtCaret(messageInput, 'Before ;;review after', 'Before ;;review'.length);
		await screen.findByRole('combobox', { name: 'Search' });

		await fireEvent.input(screen.getByRole('textbox', { name: 'Project Path' }), {
			target: { value: '/workspace/other' },
		});

		await waitFor(() => {
			expect(screen.queryByRole('combobox', { name: 'Search' })).toBeNull();
		});
	});

	it('places the caret at the start of a prefilled draft on opening', async () => {
		stubMatchMedia(false);
		validate.mockResolvedValue({ valid: true, isGitRepo: false });
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(makeRemoteSettingsSnapshot());
		render(NewChatFormTestHost, { seed: { prefill: 'Prefilled scheduled prompt' } });
		const prompt = await screen.findByPlaceholderText<HTMLTextAreaElement>(
			'How can I help you today?',
		);
		await waitFor(() => expect(document.activeElement).toBe(prompt));
		expect(prompt).toHaveProperty('value', 'Prefilled scheduled prompt');
		expect(prompt.selectionStart).toBe(0);
		expect(prompt.selectionEnd).toBe(0);
		expect(prompt.scrollTop).toBe(0);
	});

	it('settles without warnings when the form closes while settings and a path check are pending', async () => {
		stubMatchMedia(false);
		const warnings = vi.spyOn(console, 'warn').mockImplementation(() => {});
		let limitsSignal: AbortSignal | undefined;
		vi.mocked(getWorkspaceScriptPolicy).mockImplementationOnce((signal) => {
			limitsSignal = signal;
			return new Promise(() => {});
		});
		try {
			const settings = Promise.withResolvers<Awaited<ReturnType<typeof settingsApi.getRemoteSettings>>>();
			vi.mocked(settingsApi.getRemoteSettings).mockReturnValueOnce(settings.promise);
			const validation = Promise.withResolvers<ValidateStartResponse>();
			validate.mockReturnValue(validation.promise);
			const view = render(NewChatFormTestHost, {
				seed: { project: { executorId: 'local', projectPath: '/workspace/project' } },
			});
			await waitFor(() => expect(validate).toHaveBeenCalledOnce());
			await view.unmount();
			const callsAfterClose = vi.mocked(validate).mock.calls.length;
			expect(limitsSignal?.aborted).toBe(true);

			settings.resolve(makeRemoteSettingsSnapshot({ paths: { recentProjectPaths: ['/workspace/project'] } }));
			validation.resolve({ valid: true, isGitRepo: false });
			await settings.promise;
			await validation.promise;
			await new Promise((resolve) => setTimeout(resolve, 0));

			expect(validate).toHaveBeenCalledTimes(callsAfterClose);
			expect(preamblesApi.preambleSelectionPreview).not.toHaveBeenCalled();
			expect(warnings).not.toHaveBeenCalled();
		} finally {
			warnings.mockRestore();
		}
	});

	it('waits for a blocking layer to close before focusing the prompt', async () => {
		stubMatchMedia(false);
		validate.mockResolvedValue({ valid: true, isGitRepo: false });
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(makeRemoteSettingsSnapshot());
		let unblock!: () => void;
		const blocker = document.createElement('div');
		document.body.append(blocker);
		try {
			render(NewChatFormTestHost, {
				onTransientLayers: (layers) => {
					unblock = layers.register({
						id: 'test-blocking-dialog',
						kind: 'application-dialog',
						modality: 'main-inert',
						isOpen: () => true,
						element: () => blocker,
						onEscape: () => true,
						restoreFocus: () => {},
					});
				},
			});
			const prompt = await screen.findByPlaceholderText<HTMLTextAreaElement>(
				'How can I help you today?',
			);
			await waitFor(() => {
				expect(screen.queryByRole('status', { name: 'Loading chat defaults...' })).toBeNull();
			});
			await tick();
			expect(document.activeElement).not.toBe(prompt);

			unblock();

			await waitFor(() => expect(document.activeElement).toBe(prompt));
		} finally {
			blocker.remove();
		}
	});

	it('opens the directory sheet with the keyboard closed when the project path is focused on a phone', async () => {
		stubMatchMedia(true);
		await renderLoadedForm();
		const pathInput = screen.getByRole<HTMLInputElement>('textbox', { name: 'Project Path' });
		expect(pathInput.getAttribute('inputmode')).toBe('none');

		await fireEvent.click(pathInput);

		expect(await screen.findByRole('dialog', { name: 'Select Directory' })).toBeTruthy();
	});
});

describe('New Chat executor pin scope', () => {
	it.each([
		{ mobile: false, explicitFocus: false },
		{ mobile: false, explicitFocus: true },
		{ mobile: true, explicitFocus: false },
		{ mobile: true, explicitFocus: true },
	])('yields opening autofocus to focus inside the picker (mobile=$mobile, explicitFocus=$explicitFocus)', async ({ mobile, explicitFocus }) => {
		stubMatchMedia(mobile);
		const frames = new Map<number, FrameRequestCallback>();
		let frameId = 0;
		async function flushFrames(): Promise<void> {
			for (let round = 0; round < 5; round++) {
				await tick();
				const pending = [...frames.values()];
				frames.clear();
				for (const callback of pending) callback(performance.now());
			}
		}
		try {
			validate.mockResolvedValue({ valid: true, isGitRepo: false });
			vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(
				makeRemoteSettingsSnapshot({
					paths: {
						recentProjectPaths: ['/same'],
						pinnedProjectPaths: ['/same'],
						byExecutor: {
							[remoteExecutor.id]: { recentPaths: [], pinnedPaths: ['/first', '/same'] },
						},
					},
				}),
			);
			render(NewChatFormTestHost, { props: { executorSnapshots: [localExecutor, remoteExecutor] } });
			const toggle = await screen.findByRole('button', { name: 'Other executors…' });
			await waitFor(() => expect(document.activeElement).toBe(screen.getByPlaceholderText('How can I help you today?')));
			vi.stubGlobal('requestAnimationFrame', (callback: FrameRequestCallback) => {
				frames.set(++frameId, callback);
				return frameId;
			});
			vi.stubGlobal('cancelAnimationFrame', (id: number) => frames.delete(id));
			toggle.focus();
			await fireEvent.click(toggle);
			const intendedPin = screen.getByRole('button', { name: 'Worker: /same' });
			if (explicitFocus) {
				intendedPin.focus();
				expect(document.activeElement).toBe(intendedPin);
			}
			await flushFrames();
			if (explicitFocus) {
				expect(document.activeElement).toBe(intendedPin);
				await fireEvent.click(intendedPin);
				expect(screen.getByRole('button', { name: '/same' }).getAttribute('aria-pressed')).toBe('true');
				await waitFor(() => expect(validate).toHaveBeenLastCalledWith('/same', { signal: expect.any(AbortSignal), executorId: remoteExecutor.id }));
			} else if (mobile) {
				expect(document.activeElement).toBe(screen.getByRole('button', { name: 'Close' }));
			} else {
				expect(document.activeElement).toBe(screen.getByRole('button', { name: 'Worker: /first' }));
			}
		} finally {
			try {
				cleanup();
				await flushFrames();
			} finally {
				vi.unstubAllGlobals();
			}
		}
	});

	it('focuses the prompt on a remote pin choice, not on its later validation', async () => {
		validate.mockResolvedValue({ valid: true, isGitRepo: false });
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(
			makeRemoteSettingsSnapshot({
				paths: {
					recentProjectPaths: ['/same'],
					pinnedProjectPaths: ['/same'],
					byExecutor: {
						[remoteExecutor.id]: { recentPaths: [], pinnedPaths: ['/same', '/worker/pin'] },
					},
				},
			}),
		);
		render(NewChatFormTestHost, { props: { executorSnapshots: [localExecutor, remoteExecutor] } });
		const toggle = await screen.findByRole('button', { name: 'Other executors…' });
		expect(toggle.getAttribute('aria-expanded')).toBe('false');
		expect(screen.queryByRole('button', { name: 'Worker: /worker/pin' })).toBeNull();
		await screen.findByRole('button', { name: '/same' });
		const prompt = screen.getByPlaceholderText('How can I help you today?') as HTMLTextAreaElement;
		await fireEvent.input(prompt, { target: { value: 'Synthetic retained draft' } });
		await fireEvent.click(toggle);
		expect(screen.queryByRole('button', { name: 'Local: /same' })).toBeNull();
		const remotePin = screen.getByRole('button', { name: 'Worker: /same' });
		expect(remotePin.getAttribute('aria-pressed')).toBe('false');
		const validation = Promise.withResolvers<ValidateStartResponse>();
		validate.mockReturnValue(validation.promise);
		await fireEvent.click(remotePin);
		await waitFor(() => expect(document.activeElement).toBe(prompt));
		expect(toggle.getAttribute('aria-expanded')).toBe('false');
		const executor = screen.getByRole('button', { name: 'Executor: Worker' });
		executor.focus();
		validation.resolve({ valid: true, isGitRepo: false });
		await waitFor(() => expect(document.querySelector('[data-slot="project-path-field"] .text-status-success-foreground')).toBeTruthy());
		expect(document.activeElement).toBe(executor);
		expect(screen.queryByRole('button', { name: 'Worker: /same' })).toBeNull();
		expect(screen.getByRole('button', { name: '/same' }).getAttribute('aria-pressed')).toBe('true');
		expect(prompt.value).toBe('Synthetic retained draft');
		await waitFor(() =>
			expect(validate).toHaveBeenLastCalledWith('/same', {
				signal: expect.any(AbortSignal),
				executorId: remoteExecutor.id,
			}),
		);
		await waitFor(() =>
			expect(screen.queryByRole('button', { name: 'Local: /same' })).toBeNull(),
		);
		expect(screen.getByRole('button', { name: '/worker/pin' })).toBeTruthy();
	});

	it('updates live pins and disables offline, disabled and removed owners without selecting Local', async () => {
		const snapshot = makeRemoteSettingsSnapshot({
			paths: {
				pinnedProjectPaths: ['/local'],
				byExecutor: {
					[remoteExecutor.id]: { recentPaths: [], pinnedPaths: ['/worker/pin'] },
					'33333333-3333-4333-8333-333333333333': { recentPaths: [], pinnedPaths: ['/removed'] },
				},
			},
		});
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(snapshot);
		let executors!: ExecutorsStore;
		let settings!: RemoteSettingsStore;
		render(NewChatFormTestHost, {
			props: {
				executorSnapshots: [localExecutor, { ...remoteExecutor, availability: 'offline' }],
				onExecutors: (store) => {
					executors = store;
				},
				onRemoteSettings: (store) => {
					settings = store;
				},
			},
		});
		await fireEvent.click(await screen.findByRole('button', { name: 'Other executors…' }));
		const pin = screen.getByRole('button', { name: 'Worker: /worker/pin' }) as HTMLButtonElement;
		expect(pin.disabled).toBe(true);
		expect(document.getElementById(pin.getAttribute('aria-describedby')!)?.textContent).toBe(
			'Waiting for connection',
		);
		expect(
			(
				screen.getByRole('button', {
					name: '33333333-3333-4333-8333-333333333333: /removed',
				}) as HTMLButtonElement
			).disabled,
		).toBe(true);
		executors.applySnapshot([localExecutor, remoteExecutor]);
		await waitFor(() => expect(pin.disabled).toBe(false));
		executors.applySnapshot([localExecutor, { ...remoteExecutor, enabled: false }]);
		await waitFor(() => expect(pin.disabled).toBe(true));
		settings.applySnapshot({
			...snapshot,
			paths: { ...snapshot.paths, pinnedProjectPaths: ['/updated'] },
		});
		await screen.findByRole('button', { name: '/updated' });
		expect(screen.queryByRole('button', { name: '/local' })).toBeNull();
		executors.applySnapshot([localExecutor]);
		await screen.findByRole('button', { name: remoteExecutor.id + ': /worker/pin' });
	});

	it('retains the picker trigger after selecting the only executor with pins', async () => {
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(
			makeRemoteSettingsSnapshot({
				paths: {
					byExecutor: { [remoteExecutor.id]: { recentPaths: [], pinnedPaths: ['/worker/pin'] } },
				},
			}),
		);
		render(NewChatFormTestHost, { props: { executorSnapshots: [localExecutor, remoteExecutor] } });
		const toggle = await screen.findByRole('button', { name: 'Other executors…' });
		toggle.focus();
		await fireEvent.click(toggle);
		const pin = screen.getByRole('button', { name: 'Worker: /worker/pin' });
		pin.focus();
		await fireEvent.click(pin);
		toggle.focus();
		expect(toggle.isConnected).toBe(true);
		expect(document.activeElement).toBe(toggle);
		expect(toggle.getAttribute('aria-expanded')).toBe('false');
		const path = screen.getByLabelText('Project Path');
		path.focus();
		await waitFor(() =>
			expect(screen.queryByRole('button', { name: 'Other executors…' })).toBe(toggle),
		);
		expect(document.activeElement).toBe(path);
	});

	it('retains the focused picker trigger when a live update removes the final other pin', async () => {
		const snapshot = makeRemoteSettingsSnapshot({
			paths: {
				pinnedProjectPaths: ['/local'],
				byExecutor: { [remoteExecutor.id]: { recentPaths: [], pinnedPaths: ['/worker/pin'] } },
			},
		});
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(snapshot);
		let settings!: RemoteSettingsStore;
		render(NewChatFormTestHost, {
			props: {
				executorSnapshots: [localExecutor, remoteExecutor],
				onRemoteSettings: (store) => {
					settings = store;
				},
			},
		});
		const toggle = await screen.findByRole('button', { name: 'Other executors…' });
		toggle.focus();
		settings.applySnapshot({ ...snapshot, paths: { ...snapshot.paths, byExecutor: {} } });
		await waitFor(() =>
			expect(screen.queryByRole('button', { name: 'Other executors…' })).toBe(toggle),
		);
		expect(document.activeElement).toBe(toggle);
		const path = screen.getByLabelText('Project Path');
		path.focus();
		await waitFor(() =>
			expect(screen.queryByRole('button', { name: 'Other executors…' })).toBe(toggle),
		);
		expect(document.activeElement).toBe(path);
	});

	it('adds no picker trigger for a workspace with only local pins', async () => {
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(
			makeRemoteSettingsSnapshot({ paths: { pinnedProjectPaths: ['/local'] } }),
		);
		render(NewChatFormTestHost);
		await screen.findByRole('button', { name: '/local' });
		expect(screen.queryByRole('button', { name: 'Other executors…' })).toBeNull();
	});

	it('launches a named Script preset in New Chat after limits fail, blocking only Custom', async () => {
		stubMatchMedia(false);
		const warning = vi.spyOn(console, 'warn').mockImplementation(() => {});
		vi.mocked(getWorkspaceScriptPolicy).mockRejectedValueOnce(new Error('Synthetic limits outage'));
		const onStartChat = vi.fn();
		const input = await renderSubmittableForm(onStartChat);
		await waitFor(() => expect(warning).toHaveBeenCalledOnce());

		await fireEvent.click(screen.getByRole('button', { name: 'Script permissions: Use executor settings' }));
		expect((screen.getByRole('button', { name: /^Custom / }) as HTMLButtonElement).disabled).toBe(true);
		await fireEvent.click(screen.getByRole('button', { name: /^Standard / }));
		expect(screen.getByRole('button', { name: 'Script permissions: Standard' })).toBeTruthy();

		await fireEvent.keyDown(input, { key: 'Enter' });
		expect(onStartChat).toHaveBeenCalledExactlyOnceWith(
			expect.objectContaining({ chatScriptPermissions: 'standard' }),
			PROSPECTIVE_CHAT_ID,
		);
		warning.mockRestore();
	});

	it('keeps a script when the dialog closes and waits for the selection before it starts', async () => {
		stubMatchMedia(false);
		const onStartChat = vi.fn();
		const scriptId = '00000000-0000-4000-8000-000000000001';
		const automatic = '00000000-0000-4000-8000-000000000002';
		const preambleSnapshot = {
			revision: 1,
			preambles: [
				{
					...globalPreamble(scriptId, 'garcon-amp', ''),
					script: 'preamble(name="Amp")',
					snippetShortName: 'amp',
				},
			],
		};
		const input = await renderSubmittableForm(onStartChat, { preambleSnapshot });
		await fireEvent.input(input, { target: { value: '/s amp ask the Oracle' } });
		await fireEvent.keyDown(input, { key: 'Enter' });
		await screen.findByRole('button', { name: 'Remove garcon-amp' });
		cleanup();

		const preview = Promise.withResolvers<ReturnType<typeof previewResponse>>();
		vi.mocked(preamblesApi.preambleSelectionPreview).mockReturnValue(preview.promise);
		await renderLoadedForm({ onStartChat, preambleSnapshot });
		const reopened = screen.getByPlaceholderText(
			'How can I help you today?',
		) as HTMLTextAreaElement;
		expect(reopened.value).toBe('ask the Oracle');
		await screen.findByRole('button', { name: 'Remove garcon-amp' });
		const start = screen.getByRole('button', { name: 'Start session' }) as HTMLButtonElement;
		await fireEvent.keyDown(reopened, { key: 'Enter' });
		expect(start.disabled).toBe(true);
		expect(onStartChat).not.toHaveBeenCalled();

		preview.resolve(previewResponse(1, automatic, 'Team'));
		await waitFor(() => expect(start.disabled).toBe(false));
		await fireEvent.click(start);
		expect(onStartChat).toHaveBeenCalledTimes(1);
		expect(onStartChat.mock.calls[0][0].orderedPreambleIds).toEqual([automatic, scriptId]);
	});

	it('never starts a chat after closing while scripts wait for defaults preview', async () => {
		stubMatchMedia(false);
		const onStartChat = vi.fn();
		const scriptId = '00000000-0000-4000-8000-000000000001';
		const preambleSnapshot = {
			revision: 1,
			preambles: [
				{
					...globalPreamble(scriptId, 'garcon-amp', ''),
					script: 'preamble(name="Amp")',
					snippetShortName: 'amp',
				},
			],
		};
		const input = await renderSubmittableForm(onStartChat, { preambleSnapshot });
		await fireEvent.input(input, { target: { value: '/s amp' } });
		await fireEvent.keyDown(input, { key: 'Enter' });
		await screen.findByRole('button', { name: 'Remove garcon-amp' });
		cleanup();

		const preview = Promise.withResolvers<ReturnType<typeof previewResponse>>();
		vi.mocked(preamblesApi.preambleSelectionPreview).mockReturnValue(preview.promise);
		await renderLoadedForm({ onStartChat, preambleSnapshot });
		const start = screen.getByRole('button', { name: 'Start session' }) as HTMLButtonElement;
		const reopened = screen.getByPlaceholderText(
			'How can I help you today?',
		) as HTMLTextAreaElement;
		if (
			!(await waitFor(() => expect(start.disabled).toBe(true)).then(
				() => true,
				() => false,
			))
		) {
			await fireEvent.keyDown(reopened, { key: 'Enter' });
		}
		cleanup();
		preview.resolve(previewResponse(2, '00000000-0000-4000-8000-000000000002', 'Team'));
		await new Promise((resolve) => setTimeout(resolve, 50));
		expect(onStartChat).not.toHaveBeenCalled();
	});
});
