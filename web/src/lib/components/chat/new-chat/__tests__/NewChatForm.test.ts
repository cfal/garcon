import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { tick } from 'svelte';
import { loadComposerMarkdownEditor } from '../../composer/composer-markdown-editor-loader.js';
import NewChatFormTestHost from './NewChatFormTestHost.svelte';
import * as settingsApi from '$lib/api/settings';
import * as gitApi from '$lib/api/git';
import * as filesApi from '$lib/api/files';
import { ApiError } from '$lib/api/client';
import { validateStart, type ValidateStartResponse } from '$lib/api/chats';
import type { RemoteSettingsSnapshot } from '$shared/settings';
import * as snippetsApi from '$lib/api/snippets';
import * as clientChatId from '$shared/client-chat-id';
import * as preamblesApi from '$lib/api/chat-preambles';
import type { PreambleSelectionPreviewResponse } from '$lib/api/chat-preambles';
import { parseChatId } from '$shared/chat-id';
import { DIRECT_OPENAI_CHAT_COMPLETIONS_COMPATIBLE_AGENT_ID } from '$shared/agents';
import type { PreamblesSnapshot } from '$shared/preambles';
import { localExecutor, remoteExecutor, localScope } from '$lib/executors/__tests__/fixtures';
import { ModelCatalogStore, type ModelOption } from '$lib/agents/model-catalog-store.svelte';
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
	removeProjectPathFromList: vi.fn(),
}));

vi.mock('$lib/api/snippets', async (importOriginal) => {
	const actual = await importOriginal<typeof import('$lib/api/snippets')>();
	return { ...actual, expandSnippet: vi.fn() };
});

vi.mock('$shared/client-chat-id', () => ({
	createClientChatId: vi.fn(() => '1787471053739199'),
}));

function deferred<T>() {
	let resolve!: (value: T) => void;
	const promise = new Promise<T>((res) => {
		resolve = res;
	});
	return { promise, resolve };
}

type SnapshotOverrides = Partial<Omit<RemoteSettingsSnapshot, 'paths' | 'executionDefaults'>> & {
	paths?: Partial<RemoteSettingsSnapshot['paths']>;
	executionDefaults?: {
		global?: Partial<RemoteSettingsSnapshot['executionDefaults']['global']>;
		byAgent?: RemoteSettingsSnapshot['executionDefaults']['byAgent'];
	};
};

function makeSnapshot(overrides: SnapshotOverrides = {}): RemoteSettingsSnapshot {
	const snapshot: RemoteSettingsSnapshot = {
		version: 1,
		features: {
			transcriptSearch: { enabled: false },
		},
		ui: {},
		uiEffective: {},
		paths: { pinnedProjectPaths: [], browseStartPath: '', recentProjectPaths: [] },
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
	return {
		...snapshot,
		...overrides,
		paths: {
			...snapshot.paths,
			...(overrides.paths ?? {}),
		},
		executionDefaults: {
			global: {
				...snapshot.executionDefaults.global,
				...(overrides.executionDefaults?.global ?? {}),
			},
			byAgent: {
				...snapshot.executionDefaults.byAgent,
				...(overrides.executionDefaults?.byAgent ?? {}),
			},
		},
	};
}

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

async function renderSubmittableForm(
	onStartChat: () => void,
	props: {
		executionPolicy?: 'conversation' | 'literal';
		supportsImages?: boolean;
		snippetTrigger?: string;
		snippetTemplate?: string;
		snippetDefaultArguments?: string;
		preambleSnapshot?: PreamblesSnapshot;
		onRemoteSettings?: (store: RemoteSettingsStore) => void;
	} = {},
): Promise<HTMLTextAreaElement> {
	validate.mockResolvedValue({ valid: true, isGitRepo: false });
	vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(
		makeSnapshot({ paths: { recentProjectPaths: ['/workspace/project'] } }),
	);

	render(NewChatFormTestHost, { props: { ...props, onStartChat } });

	await waitFor(() => {
		expect(screen.queryByRole('status', { name: 'Loading chat defaults...' })).toBeNull();
	});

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

async function chooseProject(path: string): Promise<void> {
	vi.mocked(filesApi.browseDirectory).mockResolvedValueOnce([
		{ name: 'project selection', path, type: 'directory' },
	]);
	await fireEvent.click(screen.getByRole('button', { name: 'Choose folder' }));
	await fireEvent.click(await screen.findByRole('button', { name: 'project selection' }));
	await fireEvent.click(screen.getByRole('button', { name: 'Choose folder' }));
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

	it.each([false, true])('keeps selected tags inside the session field and retains tags on submit (mobile: %s)', async (isMobile) => {
		stubMatchMedia(isMobile);
		const onStartChat = vi.fn();
		const prompt = await renderSubmittableForm(onStartChat);
		const worktrees = screen.getByRole('region', { name: 'Worktrees' });
		const addTags = screen.getByRole('button', { name: 'Add tags to session' });
		expect(addTags.textContent).toContain('Add tags to session');
		expect(worktrees.contains(addTags)).toBe(false);
		expect(worktrees.compareDocumentPosition(addTags) & Node.DOCUMENT_POSITION_FOLLOWING).not.toBe(0);

		await fireEvent.click(addTags);
		const tagInput = screen.getByPlaceholderText('Type a tag...');
		await fireEvent.input(tagInput, { target: { value: 'review' } });
		await fireEvent.keyDown(tagInput, { key: 'Enter' });
		const removeTag = screen.getByRole('button', { name: 'Remove tag review' });
		const tagRow = document.querySelector('[data-slot="new-chat-tags-row"]');
		expect(tagRow?.contains(removeTag)).toBe(true);
		expect(tagRow?.contains(tagInput)).toBe(true);
		expect(screen.queryByText('Add tags to session')).toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: 'Add tags to session' }));
		expect(screen.queryByPlaceholderText('Type a tag...')).toBeNull();
		expect(removeTag.isConnected).toBe(true);
		expect(prompt.value).toBe('first line');
		await fireEvent.click(screen.getByRole('button', { name: 'Start session' }));
		expect(onStartChat).toHaveBeenCalledWith(expect.objectContaining({ tags: ['review'] }), PROSPECTIVE_CHAT_ID);
	});

	it('restores the empty tag label after removing the last tag without changing the prompt', async () => {
		const prompt = await renderSubmittableForm(vi.fn());
		await fireEvent.click(screen.getByRole('button', { name: 'Add tags to session' }));
		const tagInput = screen.getByPlaceholderText('Type a tag...');
		await fireEvent.input(tagInput, { target: { value: 'review' } });
		await fireEvent.keyDown(tagInput, { key: 'Enter' });
		expect(screen.queryByText('Add tags to session')).toBeNull();
		await fireEvent.keyDown(tagInput, { key: 'Backspace' });
		expect(screen.getByText('Add tags to session')).toBeTruthy();
		expect(screen.getByPlaceholderText('Type a tag...')).toBe(tagInput);
		await fireEvent.keyDown(tagInput, { key: 'Escape' });
		expect(screen.queryByPlaceholderText('Type a tag...')).toBeNull();
		expect(screen.getByText('Add tags to session')).toBeTruthy();
		expect(prompt.value).toBe('first line');
	});

	it.each([localExecutor, remoteExecutor])(
		'submits a project-only seed on $id with the retained prompt',
		async (executor) => {
			stubMatchMedia(false);
			validate.mockResolvedValue({ valid: true, isGitRepo: false });
			vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(makeSnapshot());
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
			const projectName = executor.id === 'local' ? '/workspace/selected' : 'Worker: /workspace/selected';
			expect((await screen.findByRole('button', { name: projectName })).getAttribute('aria-pressed')).toBe('true');
			expect(screen.queryByRole('textbox', { name: 'Project Path' })).toBeNull();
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
		remoteSettings.applySnapshot(makeSnapshot({ version: 2 }));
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
		remoteSettings.applySnapshot(makeSnapshot({ version: 2, pinnedChatIds: ['1700000000000001'] }));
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
		remoteSettings.applyOptimisticSnapshot(makeSnapshot({ pinnedChatIds: ['1700000000000001'] }));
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
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(makeSnapshot());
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
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(makeSnapshot());
		render(NewChatFormTestHost, { composerInputMode: 'formatted' });
		await waitFor(() => expect(loadComposerMarkdownEditor).toHaveBeenCalled());
	});

	it.each([
		['source', 'conversation'],
		['formatted', 'literal'],
	] as const)('keeps %s / %s input in the source editor', async (composerInputMode, executionPolicy) => {
		stubMatchMedia(false);
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(makeSnapshot());
		render(NewChatFormTestHost, { composerInputMode, executionPolicy });
		await waitFor(() => expect(screen.queryByRole('status', { name: 'Loading chat defaults...' })).toBeNull());
		expect(loadComposerMarkdownEditor).not.toHaveBeenCalled();
	});

	it('retains cached selection and text while catalog failure blocks click and Enter until retry', async () => {
		stubMatchMedia(false);
		validate.mockResolvedValue({ valid: true, isGitRepo: false });
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(makeSnapshot({ paths: { recentProjectPaths: ['/workspace/project'] } }));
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
		localStorage.clear();
		vi.unstubAllGlobals();
		vi.mocked(filesApi.browseDirectory).mockReset().mockResolvedValue([]);
		vi.mocked(filesApi.createDirectory).mockReset();
		vi.mocked(gitApi.getGitWorktrees).mockReset();
		vi.mocked(snippetsApi.expandSnippet).mockReset();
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

	it('retains explicit helpers and submits literal slash source unchanged', async () => {
		stubMatchMedia(false);
		const onStartChat = vi.fn();
		const input = await renderSubmittableForm(onStartChat, { executionPolicy: 'literal' });
		expect(screen.queryByRole('button', { name: 'Edit preambles' })).toBeNull();
		expect(screen.getByRole('button', { name: 'Refine prompt' })).toBeTruthy();
		const firstMessage = '/snippet untouched\n  ';
		await fireEvent.input(input, { target: { value: firstMessage } });
		await fireEvent.keyDown(input, { key: 'Enter' });
		expect(onStartChat).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ firstMessage }), PROSPECTIVE_CHAT_ID);
		expect(snippetsApi.expandSnippet).not.toHaveBeenCalled();
	});

	it('reveals the form after settings and loads preamble data independently', async () => {
		stubMatchMedia(false);
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(
			makeSnapshot({ paths: { recentProjectPaths: ['/workspace/project'] } }),
		);
		const validation = deferred<ValidateStartResponse>();
		validate.mockReturnValue(validation.promise);
		const catalog = deferred<PreamblesSnapshot>();
		const preview = deferred<PreambleSelectionPreviewResponse>();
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
		expect(screen.getByText('Fetching preambles…')).toBeTruthy();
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
		expect(await screen.findByText('Add preambles to session')).toBeTruthy();
		expect(screen.queryByRole('button', { name: 'Clear preambles' })).toBeNull();

		await fireEvent.click(screen.getByRole('button', { name: 'Edit preambles' }));
		await waitFor(() => expect(loadPreambles).toHaveBeenCalledOnce());
		expect(screen.getByText('Loading preambles...')).toBeTruthy();
		catalog.resolve({ revision: 1, preambles: [] });
		await waitFor(() => expect(screen.queryByText('Loading preambles...')).toBeNull());
		expect(preamblesApi.preambleSelectionPreview).toHaveBeenCalledOnce();
		expect(screen.getByText('Add preambles to session')).toBeTruthy();
	});

	it('refreshes previews when the catalog is newer and after later revisions', async () => {
		stubMatchMedia(false);
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(
			makeSnapshot({ paths: { recentProjectPaths: ['/workspace/project'] } }),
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
			makeSnapshot({ paths: { recentProjectPaths: ['/workspace/project'] } }),
		);
		validate.mockResolvedValue({ valid: true, isGitRepo: false });
		const firstPreview = deferred<PreambleSelectionPreviewResponse>();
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

	it('refreshes the preview after an invalidation without loading the catalog', async () => {
		stubMatchMedia(false);
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(
			makeSnapshot({ paths: { recentProjectPaths: ['/workspace/project'] } }),
		);
		validate.mockResolvedValue({ valid: true, isGitRepo: false });
		const firstId = '3502b645-222b-49d2-ac39-1c91f9fb1174';
		const secondId = 'e767feba-8cbf-4ec4-9b16-f907bcb40836';
		vi.mocked(preamblesApi.preambleSelectionPreview)
			.mockResolvedValueOnce(previewResponse(1, firstId, 'First'))
			.mockResolvedValueOnce(previewResponse(2, secondId, 'Second'));
		const loadPreambles = vi.fn();
		let preambles!: PreamblesStore;

		render(NewChatFormTestHost, {
			props: {
				preambleSnapshot: null,
				loadPreambles,
				onPreambles: (store) => (preambles = store),
			},
		});

		expect(await screen.findByText('First')).toBeTruthy();
		await preambles.refreshIfLoaded();
		expect(await screen.findByText('Second')).toBeTruthy();
		expect(preamblesApi.preambleSelectionPreview).toHaveBeenCalledTimes(2);
		expect(loadPreambles).not.toHaveBeenCalled();
	});

	it.each(['instance', 'base'] as const)('resets mobile folder navigation when the same executor %s changes', async (change) => {
		stubMatchMedia(true);
		const remote = { ...remoteExecutor, executorServices: localExecutor.executorServices };
		const chatsApi = await import('$lib/api/chats');
		vi.mocked(chatsApi.validateStart).mockResolvedValue({ valid: true, isGitRepo: false });
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(makeSnapshot({
			paths: { byExecutor: { [remote.id]: { defaultPath: '/worker/project', pinnedPaths: [], recentPaths: [] } } },
			recentAgentSettings: [{ agentId: 'claude', model: 'opus', executorId: remote.id,
				apiProviderId: null, modelEndpointId: null, modelProtocol: null }],
		}));
		const oldListing = deferred<Awaited<ReturnType<typeof filesApi.browseDirectory>>>();
		const newListing = deferred<Awaited<ReturnType<typeof filesApi.browseDirectory>>>();
		let replaced = false;
		vi.mocked(filesApi.browseDirectory).mockImplementation((path) => {
			if (replaced) return newListing.promise;
			return path === '/worker'
				? Promise.resolve([{ name: 'root-child', path: '/worker/root-child', type: 'directory' }])
				: oldListing.promise;
		});
		let executors!: ExecutorsStore;
		render(NewChatFormTestHost, { executorSnapshots: [localExecutor, remote],
			onExecutors: store => { executors = store; } });
		await screen.findByText('This folder has no Git worktrees. New chats will use this folder.');
		await fireEvent.click(screen.getByRole('button', { name: 'Choose folder' }));
		await fireEvent.click(await screen.findByRole('button', { name: 'root-child' }));
		const oldDialog = screen.getByRole('dialog', { name: 'Select Directory' });
		expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Select this directory' }).disabled).toBe(false);
		executors.applySnapshot([localExecutor, { ...remote, label: 'Renamed worker' }]);
		await tick();
		expect(screen.getByRole('dialog', { name: 'Select Directory' })).toBe(oldDialog);
		expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Select this directory' }).disabled).toBe(false);
		const nextRoot = change === 'base' ? '/replacement' : '/worker';
		replaced = true;
		executors.applySnapshot([localExecutor, { ...remote,
			...(change === 'instance' ? { instanceId: 'replacement-instance' } : { projectBasePath: nextRoot }),
		}]);
		await tick();
		await waitFor(() => expect(filesApi.browseDirectory).toHaveBeenLastCalledWith(nextRoot, { signal: expect.any(AbortSignal) }, remote.id));
		expect(screen.getByRole('dialog', { name: 'Select Directory' })).not.toBe(oldDialog);
		const confirm = screen.getByRole<HTMLButtonElement>('button', { name: 'Select this directory' });
		expect(confirm.disabled).toBe(true);
		await fireEvent.click(confirm);
		oldListing.resolve([]);
		await tick();
		expect(confirm.disabled).toBe(true);
		expect(screen.queryByRole('button', { name: 'Worker: /worker/root-child' })).toBeNull();
		newListing.resolve([]);
		await waitFor(() => expect(confirm.disabled).toBe(false));
	});

	it('debounces manual path typing without validating intermediate edits', async () => {
		stubMatchMedia(false);
		await renderSubmittableForm(vi.fn());
		await fireEvent.click(screen.getByRole('button', { name: 'Choose folder' }));
		const field = screen.getByRole('textbox', { name: 'Project Path' });
		const chatsApi = await import('$lib/api/chats');
		vi.mocked(chatsApi.validateStart).mockClear();
		for (const value of ['/workspace/m', '/workspace/man', '/workspace/manual']) {
			await fireEvent.input(field, { target: { value } });
		}
		expect(chatsApi.validateStart).not.toHaveBeenCalled();
		await waitFor(() => expect(chatsApi.validateStart).toHaveBeenCalledExactlyOnceWith('/workspace/manual', { executorId: 'local' }));
	});

	it.each([localExecutor, remoteExecutor])('offers direct mobile manual entry and reports invalid paths without Git ($kind)', async (executor) => {
		stubMatchMedia(true);
		const chatsApi = await import('$lib/api/chats');
		vi.mocked(chatsApi.validateStart).mockImplementation(async (path) => path.endsWith('/missing')
			? { valid: false, errorCode: 'path_not_found' }
			: { valid: true, isGitRepo: false });
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(makeSnapshot({
			paths: { recentProjectPaths: ['/workspace/project'], byExecutor: { [executor.id]: {
				defaultPath: `${executor.projectBasePath}/project`, pinnedPaths: [], recentPaths: [],
			} } },
			recentAgentSettings: [{ agentId: 'claude', model: 'opus', executorId: executor.id,
				apiProviderId: null, modelEndpointId: null, modelProtocol: null }],
		}));
		const services = { ...localExecutor.executorServices, git: false };
		const onStartChat = vi.fn();
		render(NewChatFormTestHost, { onStartChat, executorSnapshots: [
			{ ...localExecutor, executorServices: services }, { ...remoteExecutor, executorServices: services },
		] });
		const prompt = await screen.findByPlaceholderText<HTMLTextAreaElement>('How can I help you today?');
		await fireEvent.input(prompt, { target: { value: 'Retained Files-only draft' } });
		await screen.findByText('Git unavailable');
		await fireEvent.click(screen.getByRole('button', { name: 'Enter path' }));
		const field = screen.getByRole('textbox', { name: 'Project Path' });
		expect(document.activeElement).toBe(field);
		expect(screen.queryByRole('dialog', { name: 'Select Directory' })).toBeNull();
		expect(filesApi.browseDirectory).not.toHaveBeenCalled();
		const escape = new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true });
		field.dispatchEvent(escape);
		expect(escape.defaultPrevented).toBe(false);
		await fireEvent.input(field, { target: { value: `${executor.projectBasePath}/missing` } });
		await screen.findByText('Path does not exist.');
		expect(screen.queryByText('Git unavailable')).toBeNull();
		expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Start session' }).disabled).toBe(true);
		await fireEvent.keyDown(field, { key: 'Enter' });
		expect(onStartChat).not.toHaveBeenCalled();
		const chosenPath = `${executor.projectBasePath}/manual`;
		await fireEvent.input(field, { target: { value: chosenPath } });
		await waitFor(() => expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Start session' }).disabled).toBe(false));
		await fireEvent.click(screen.getByRole('button', { name: 'Start session' }));
		expect(onStartChat).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
			executorId: executor.id, projectPath: chosenPath, firstMessage: 'Retained Files-only draft',
		}), PROSPECTIVE_CHAT_ID);
	});

	it.each([false, true].flatMap(isMobile => [localExecutor, remoteExecutor].map(executor => ({ executor, isMobile }))))(
		'keeps manual entry available without Files and retains unavailable drafts ($executor.kind, mobile: $isMobile)', async ({ executor, isMobile }) => {
		stubMatchMedia(isMobile);
		const rootPath = executor.projectBasePath;
		const chatsApi = await import('$lib/api/chats');
		vi.mocked(chatsApi.validateStart).mockImplementation(async (path) => path.endsWith('/missing')
			? { valid: false, errorCode: 'path_not_found' }
			: { valid: true, isGitRepo: false });
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(makeSnapshot({
			recentAgentSettings: [{ agentId: 'claude', model: 'opus', executorId: executor.id,
				apiProviderId: null, modelEndpointId: null, modelProtocol: null }],
		}));
		const services = { ...localExecutor.executorServices, files: false, git: false };
		const snapshots = [
			{ ...localExecutor, executorServices: services },
			{ ...remoteExecutor, executorServices: services },
		];
		let executors!: ExecutorsStore;
		const onStartChat = vi.fn();
		render(NewChatFormTestHost, { onStartChat, executorSnapshots: snapshots,
			onExecutors: store => { executors = store; },
		});
		const prompt = await screen.findByPlaceholderText<HTMLTextAreaElement>('How can I help you today?');
		await fireEvent.input(prompt, { target: { value: 'Retained manual-only draft' } });
		await screen.findByText('Git unavailable');
		expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Choose folder' }).disabled).toBe(true);
		const reveal = screen.getByRole<HTMLButtonElement>('button', { name: 'Enter path' });
		expect(reveal.disabled).toBe(false);
		await fireEvent.click(reveal);
		const field = screen.getByRole<HTMLInputElement>('textbox', { name: 'Project Path' });
		expect(field.disabled).toBe(false);
		expect(document.activeElement).toBe(field);
		const tab = new KeyboardEvent('keydown', { key: 'Tab', bubbles: true, cancelable: true });
		field.dispatchEvent(tab);
		expect(tab.defaultPrevented).toBe(false);
		expect(filesApi.browseDirectory).not.toHaveBeenCalled();
		await fireEvent.input(field, { target: { value: `${rootPath}/missing` } });
		await waitFor(() => expect(field.title).toBe('Path does not exist.'));
		const submit = screen.getByRole<HTMLButtonElement>('button', { name: 'Start session' });
		expect(submit.disabled).toBe(true);
		await fireEvent.click(submit);
		await fireEvent.keyDown(prompt, { key: 'Enter' });
		expect(onStartChat).not.toHaveBeenCalled();
		const chosenPath = `${rootPath}/manual`;
		await fireEvent.input(field, { target: { value: chosenPath } });
		await fireEvent.keyDown(field, { key: 'Enter' });
		await waitFor(() => expect(submit.disabled).toBe(false));
		expect(onStartChat).not.toHaveBeenCalled();
		executors.applySnapshot(snapshots.map(snapshot => snapshot.id === executor.id
			? { ...snapshot, availability: 'offline' } : snapshot));
		await waitFor(() => expect(submit.disabled).toBe(true));
		expect(field.value).toBe(chosenPath);
		expect(field.disabled).toBe(false);
		expect(prompt.value).toBe('Retained manual-only draft');
		await fireEvent.keyDown(prompt, { key: 'Enter' });
		expect(onStartChat).not.toHaveBeenCalled();
		executors.applySnapshot(snapshots);
		await waitFor(() => expect(submit.disabled).toBe(false));
		await fireEvent.click(submit);
		expect(onStartChat).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
			executorId: executor.id, projectPath: chosenPath, firstMessage: 'Retained manual-only draft',
		}), PROSPECTIVE_CHAT_ID);
		expect(filesApi.browseDirectory).not.toHaveBeenCalled();
	});

	it.each([localExecutor, remoteExecutor])('completes and cycles manual paths with synchronized selection and validation ($kind)', async (executor) => {
		stubMatchMedia(false);
		const rootPath = executor.projectBasePath;
		const chatsApi = await import('$lib/api/chats');
		vi.mocked(chatsApi.validateStart).mockResolvedValue({ valid: true, isGitRepo: false });
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(makeSnapshot({
			paths: { recentProjectPaths: [`${rootPath}/project`], byExecutor: { [executor.id]: {
				defaultPath: `${rootPath}/project`, pinnedPaths: [], recentPaths: [],
			} } },
			recentAgentSettings: [{ agentId: 'claude', model: 'opus', executorId: executor.id,
				apiProviderId: null, modelEndpointId: null, modelProtocol: null }],
		}));
		vi.mocked(filesApi.browseDirectory).mockImplementation(async (directory) => directory === '/'
			? [{ name: rootPath.slice(1), path: rootPath, type: 'directory' }]
			: [
			{ name: 'src', path: `${rootPath}/src`, type: 'directory' },
			{ name: 'scripts', path: `${rootPath}/scripts`, type: 'directory' },
			{ name: 'other', path: `${rootPath}/other`, type: 'directory' },
		]);
		const onStartChat = vi.fn();
		render(NewChatFormTestHost, { onStartChat, executorSnapshots: [localExecutor,
			{ ...remoteExecutor, executorServices: localExecutor.executorServices }],
		});
		const prompt = await screen.findByPlaceholderText<HTMLTextAreaElement>('How can I help you today?');
		await fireEvent.input(prompt, { target: { value: 'Retained completed-path draft' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Choose folder' }));
		const field = screen.getByRole<HTMLInputElement>('textbox', { name: 'Project Path' });
		await fireEvent.input(field, { target: { value: `${rootPath}/s` } });
		const tab = new KeyboardEvent('keydown', { key: 'Tab', bubbles: true, cancelable: true });
		field.dispatchEvent(tab);
		expect(tab.defaultPrevented).toBe(true);
		await waitFor(() => expect(filesApi.browseDirectory).toHaveBeenCalledWith(rootPath, undefined, executor.id));
		await tick();
		await fireEvent.keyDown(field, { key: 'Tab' });
		await waitFor(() => expect(field.value).toBe(`${rootPath}/scripts`));
		await waitFor(() => expect(chatsApi.validateStart).toHaveBeenLastCalledWith(`${rootPath}/scripts`, { executorId: executor.id }));
		const label = executor.id === 'local' ? `${rootPath}/scripts` : `Worker: ${rootPath}/scripts`;
		expect(screen.getByRole('button', { name: label }).getAttribute('aria-pressed')).toBe('true');
		const backwardsTab = new KeyboardEvent('keydown', { key: 'Tab', shiftKey: true, bubbles: true, cancelable: true });
		field.dispatchEvent(backwardsTab);
		expect(backwardsTab.defaultPrevented).toBe(false);
		await fireEvent.keyDown(field, { key: 'Escape' });
		await fireEvent.click(screen.getByRole('button', { name: 'Choose folder' }));
		expect(field.value).toBe(rootPath);
		await fireEvent.keyDown(field, { key: 'Tab' });
		await waitFor(() => expect(field.value).toBe(`${rootPath}/`));
		expect(filesApi.browseDirectory).toHaveBeenCalledWith('/', undefined, executor.id);
		await fireEvent.input(field, { target: { value: `${rootPath}/o` } });
		await fireEvent.keyDown(field, { key: 'Tab' });
		await waitFor(() => expect(field.value).toBe(`${rootPath}/other/`));
		await waitFor(() => expect(chatsApi.validateStart).toHaveBeenLastCalledWith(`${rootPath}/other/`, { executorId: executor.id }));
		const completedLabel = executor.id === 'local' ? `${rootPath}/other/` : `Worker: ${rootPath}/other/`;
		expect(screen.getByRole('button', { name: completedLabel }).getAttribute('aria-pressed')).toBe('true');
		expect(prompt.value).toBe('Retained completed-path draft');
		expect(onStartChat).not.toHaveBeenCalled();
		await fireEvent.keyDown(field, { key: 'Enter' });
		await waitFor(() => expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Start session' }).disabled).toBe(false));
		expect(onStartChat).not.toHaveBeenCalled();
		await fireEvent.click(screen.getByRole('button', { name: 'Start session' }));
		expect(onStartChat).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
			executorId: executor.id, projectPath: `${rootPath}/other/`, firstMessage: 'Retained completed-path draft',
		}), PROSPECTIVE_CHAT_ID);
	});

	it.each(['offline', 'files'] as const)('retains an open chooser draft across %s loss on Local and remote', async (loss) => {
		const chatsApi = await import('$lib/api/chats');
		vi.mocked(chatsApi.validateStart).mockResolvedValue({ valid: true, isGitRepo: false });
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValue(makeSnapshot());
		for (const executor of [localExecutor, remoteExecutor]) {
			const rootPath = executor.projectBasePath;
			const chosenPath = `${rootPath}/edited-offline`;
			const snapshots = [localExecutor, {
				...remoteExecutor,
				executorServices: { ...remoteExecutor.executorServices, files: true },
			}];
			let executors!: ExecutorsStore;
			const onStartChat = vi.fn();
			const view = render(NewChatFormTestHost, {
				seed: { project: { executorId: executor.id, projectPath: `${rootPath}/selected` }, prefill: 'Retain the chooser draft' },
				executorSnapshots: snapshots,
				onExecutors: store => { executors = store; }, onStartChat,
			});
			await screen.findByPlaceholderText('How can I help you today?');
			await fireEvent.click(await screen.findByRole('button', { name: 'Choose folder' }));
			const input = () => screen.getByRole<HTMLInputElement>('textbox', { name: 'Project Path' });
			expect(input().value).toBe(rootPath);
			executors.applySnapshot(snapshots.map(snapshot => snapshot.id !== executor.id ? snapshot
				: loss === 'offline' ? { ...snapshot, availability: 'offline' }
				: { ...snapshot, executorServices: { ...snapshot.executorServices, files: false } }));
			await waitFor(() => expect(input().value).toBe(`${rootPath}/selected`));
			expect(screen.queryByRole('dialog', { name: 'Select Directory' })).toBeNull();
			await fireEvent.input(input(), { target: { value: chosenPath } });
			await fireEvent.keyDown(input(), { key: 'Enter' });
			expect(onStartChat).not.toHaveBeenCalled();
			executors.applySnapshot(snapshots);
			await waitFor(() => expect(input().value).toBe(chosenPath));
			expect(screen.queryByRole('dialog', { name: 'Select Directory' })).toBeNull();
			expect(screen.getByDisplayValue('Retain the chooser draft')).toBeTruthy();
			const submit = screen.getByRole<HTMLButtonElement>('button', { name: 'Start session' });
			await waitFor(() => expect(submit.disabled).toBe(false));
			await fireEvent.click(submit);
			expect(onStartChat).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
				executorId: executor.id, projectPath: chosenPath, firstMessage: 'Retain the chooser draft',
			}), PROSPECTIVE_CHAT_ID);
			view.unmount();
		}
	});

	it.each([false, true].flatMap(isMobile => [localExecutor, remoteExecutor].map(executor => ({ executor, isMobile }))))(
		'browses the executor root on every open and accepts a manual path ($executor.kind, mobile: $isMobile)', async ({ executor, isMobile }) => {
		stubMatchMedia(isMobile);
		const rootPath = executor.projectBasePath;
		const projectPath = `${rootPath}/project`;
		const pastedPath = `${rootPath}/manual folder`;
		const chatsApi = await import('$lib/api/chats');
		vi.mocked(chatsApi.validateStart).mockResolvedValue({ valid: true, isGitRepo: false });
		vi.mocked(filesApi.browseDirectory).mockImplementation(async (path) => path === rootPath
			? [{ name: 'root-child', path: `${rootPath}/root-child`, type: 'directory' }]
			: []);
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(makeSnapshot({
			paths: { recentProjectPaths: [projectPath], byExecutor: { [executor.id]: {
				defaultPath: projectPath, pinnedPaths: [], recentPaths: [],
			} } },
			recentAgentSettings: [{ agentId: 'claude', model: 'opus', executorId: executor.id,
				apiProviderId: null, modelEndpointId: null, modelProtocol: null }],
		}));
		const onStartChat = vi.fn();
		render(NewChatFormTestHost, { onStartChat,
			executorSnapshots: [localExecutor, { ...remoteExecutor, executorServices: localExecutor.executorServices }],
		});
		const prompt = await screen.findByPlaceholderText<HTMLTextAreaElement>('How can I help you today?');
		await fireEvent.input(prompt, { target: { value: 'Retained manual-path draft' } });
		await waitFor(() => expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Start session' }).disabled).toBe(false));
		const validationsBeforeOpen = vi.mocked(chatsApi.validateStart).mock.calls.length;
		expect(screen.queryByRole('textbox', { name: 'Project Path' })).toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: 'Choose folder' }));
		await screen.findByRole('button', { name: 'root-child' });
		expect(filesApi.browseDirectory).toHaveBeenLastCalledWith(rootPath, { signal: expect.any(AbortSignal) }, executor.id);
		const rootField = screen.getByRole<HTMLInputElement>('textbox', { name: 'Project Path' });
		expect(rootField.value).toBe(rootPath);
		expect(rootField.closest('[data-slot="project-path-field"]')?.querySelector('.text-status-success-foreground')).toBeNull();
		expect(chatsApi.validateStart).toHaveBeenLastCalledWith(projectPath, { executorId: executor.id });
		expect(prompt.value).toBe('Retained manual-path draft');
		await fireEvent.keyDown(rootField, { key: 'Escape' });
		expect(rootField.value).toBe(projectPath);
		expect(chatsApi.validateStart).toHaveBeenCalledTimes(validationsBeforeOpen);
		await fireEvent.click(screen.getByRole('button', { name: 'Choose folder' }));
		await screen.findByRole('button', { name: 'root-child' });
		await fireEvent.click(screen.getByRole('button', { name: 'root-child' }));
		await waitFor(() => expect(filesApi.browseDirectory).toHaveBeenLastCalledWith(`${rootPath}/root-child`, { signal: expect.any(AbortSignal) }, executor.id));
		if (isMobile) {
			await fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
		} else {
			await fireEvent.click(screen.getByRole('button', { name: 'Choose folder' }));
		}
		expect(screen.getByRole('button', { name: 'Choose folder' }).getAttribute('aria-expanded')).toBe('false');
		await fireEvent.click(screen.getByRole('button', { name: 'Choose folder' }));
		await screen.findByRole('button', { name: 'root-child' });
		expect(filesApi.browseDirectory).toHaveBeenLastCalledWith(rootPath, { signal: expect.any(AbortSignal) }, executor.id);
		const field = screen.getByRole<HTMLInputElement>('textbox', { name: 'Project Path' });
		expect(field.value).toBe(rootPath);
		expect(prompt.value).toBe('Retained manual-path draft');
		await fireEvent.keyDown(field, { key: 'Escape' });
		expect(field.value).toBe(isMobile ? projectPath : `${rootPath}/root-child`);
		await fireEvent.click(screen.getByRole('button', { name: 'Choose folder' }));
		await screen.findByRole('button', { name: 'root-child' });
		await fireEvent.keyDown(field, { key: 'Enter' });
		await waitFor(() => expect(chatsApi.validateStart).toHaveBeenLastCalledWith(rootPath, { executorId: executor.id }));
		expect(field.value).toBe(rootPath);
		expect(screen.queryByRole('dialog', { name: 'Select Directory' })).toBeNull();
		expect(onStartChat).not.toHaveBeenCalled();
		await fireEvent.click(screen.getByRole('button', { name: 'Choose folder' }));
		await screen.findByRole('button', { name: 'root-child' });
		if (isMobile) await fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
		await fireEvent.input(field, { target: { value: pastedPath } });
		if (!isMobile) {
			await waitFor(() => expect(filesApi.browseDirectory).toHaveBeenLastCalledWith(rootPath, { signal: expect.any(AbortSignal) }, executor.id));
			expect(screen.queryByRole('button', { name: 'root-child' })).toBeNull();
		}
		await fireEvent.keyDown(field, { key: 'Enter' });
		await waitFor(() => expect(chatsApi.validateStart).toHaveBeenLastCalledWith(pastedPath, { executorId: executor.id }));
		expect(onStartChat).not.toHaveBeenCalled();
		expect(prompt.value).toBe('Retained manual-path draft');
		await waitFor(() => expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Start session' }).disabled).toBe(false));
		await fireEvent.click(screen.getByRole('button', { name: 'Start session' }));
		expect(onStartChat).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
			executorId: executor.id, projectPath: pastedPath, firstMessage: 'Retained manual-path draft',
		}), PROSPECTIVE_CHAT_ID);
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
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(makeSnapshot({
			paths: { recentProjectPaths: [projectPath], byExecutor: { [executor.id]: { defaultPath: projectPath, recentPaths: [], pinnedPaths: [] } } },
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
		expect(screen.queryByRole('textbox', { name: 'Project Path' })).toBeNull();
		await screen.findByText('Path does not exist.');
		const messageInput = screen.getByPlaceholderText('How can I help you today?');
		await fireEvent.input(messageInput, { target: { value: 'Synthetic first message' } });
		const submit = screen.getByRole<HTMLButtonElement>('button', { name: 'Start session' });
		expect(submit.disabled).toBe(true);
		await fireEvent.click(screen.getByRole('button', { name: 'Choose folder' }));
		const browseField = screen.getByRole<HTMLInputElement>('textbox', { name: 'Project Path' });
		expect(browseField.value).toBe(executor.projectBasePath);
		expect(browseField.title).toBe('');
		expect(browseField.closest('[data-slot="project-path-field"]')?.querySelector('.text-destructive')).toBeNull();
		expect(submit.disabled).toBe(true);
		await fireEvent.click(await screen.findByRole('button', { name: 'New directory' }));
		await fireEvent.input(screen.getByRole('textbox', { name: 'Directory name' }), { target: { value: 'fresh' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Create' }));
		await waitFor(() => expect(filesApi.createDirectory).toHaveBeenCalledExactlyOnceWith({
			executorId: executor.id, parentPath: executor.projectBasePath, name: 'fresh',
		}));
		await waitFor(() => expect(screen.queryByRole('textbox', { name: 'Directory name' })).toBeNull());
		if (isMobile) await fireEvent.click(screen.getByRole('button', { name: 'Select this directory' }));
		if (!isMobile) await fireEvent.click(screen.getByRole('button', { name: 'Choose folder' }));
		expect(screen.queryByRole('dialog', { name: 'Select Directory' })).toBeNull();
		await waitFor(() => expect(submit.disabled).toBe(false));
		expect(screen.queryByText('Path does not exist.')).toBeNull();
		expect(validate).toHaveBeenLastCalledWith(projectPath, { executorId: executor.id });
		if (isMobile) await fireEvent.click(submit);
		else await fireEvent.keyDown(messageInput, { key: 'Enter' });
		expect(onStartChat).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
			executorId: executor.id, projectPath, firstMessage: 'Synthetic first message',
		}), PROSPECTIVE_CHAT_ID);
	});

	it('reveals the replacement form after reopening while the current path is invalid', async () => {
		stubMatchMedia(false);
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(
			makeSnapshot({ paths: { recentProjectPaths: ['/workspace/project'] } }),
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
		await chooseProject('/workspace/missing');
		await screen.findByText('Path does not exist.');
		expect(await screen.findByText('Preambles unavailable')).toBeTruthy();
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
			makeSnapshot({ paths: { recentProjectPaths: ['/workspace/project'] } }),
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
		expect(screen.queryByText('Security constraints')).toBeNull();
		const label = document.querySelector<HTMLElement>('[data-slot="new-chat-preambles-label"]');
		const pills = document.querySelectorAll<HTMLElement>('[data-slot="new-chat-preamble-pill"]');
		const narrowOverflow = document.querySelector<HTMLElement>(
			'[data-slot="new-chat-preambles-overflow-narrow"]',
		);
		const wideOverflow = document.querySelector<HTMLElement>(
			'[data-slot="new-chat-preambles-overflow-wide"]',
		);
		expect(label).toBeNull();
		expect(screen.queryByText('Add preambles to session')).toBeNull();
		expect(pills).toHaveLength(2);
		expect(narrowOverflow?.textContent?.trim()).toBe('and 4 more');
		expect(wideOverflow?.textContent?.trim()).toBe('and 3 more');
	});

	it('clears all preambles immediately without submitting the form', async () => {
		stubMatchMedia(false);
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(
			makeSnapshot({ paths: { recentProjectPaths: ['/workspace/project'] } }),
		);
		validate.mockResolvedValue({ valid: true, isGitRepo: false });
		const preambleId = '3502b645-222b-49d2-ac39-1c91f9fb1174';
		const clearedPreview = deferred<PreambleSelectionPreviewResponse>();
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
		const edit = screen.getByRole('button', { name: 'Edit preambles' });
		const clear = screen.getByRole('button', { name: 'Clear preambles' }) as HTMLButtonElement;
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
		expect(await screen.findByText('Add preambles to session')).toBeTruthy();
		expect(screen.queryByRole('button', { name: 'Clear preambles' })).toBeNull();
	});

	it.each(['Escape', 'Cancel', 'Apply'] as const)(
		'returns focus to the preamble control after closing with %s while tags remain open',
		async (closeAction) => {
			stubMatchMedia(false);
			vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(
				makeSnapshot({ paths: { recentProjectPaths: ['/workspace/project'] } }),
			);
			const chatsApi = await import('$lib/api/chats');
			vi.mocked(chatsApi.validateStart).mockResolvedValue({ valid: true, isGitRepo: false });
			render(NewChatFormTestHost);
			await screen.findByText('Add preambles to session');
			await fireEvent.click(screen.getByRole('button', { name: 'Add tags to session' }));
			const tagInput = screen.getByPlaceholderText('Type a tag...');
			const edit = screen.getByRole('button', { name: 'Edit preambles' });
			edit.focus();
			await fireEvent.click(edit);
			const picker = await screen.findByRole('dialog');
			if (closeAction === 'Escape') await fireEvent.keyDown(picker, { key: 'Escape' });
			else await fireEvent.click(within(picker).getByRole('button', { name: closeAction }));
			await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
			await waitFor(() => expect(document.activeElement).toBe(edit));
			expect(screen.getByPlaceholderText('Type a tag...')).toBe(tagInput);
		},
	);

	it('retries a failed automatic preamble preview without opening the picker', async () => {
		stubMatchMedia(false);
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(
			makeSnapshot({ paths: { recentProjectPaths: ['/workspace/project'] } }),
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

		expect((await screen.findByRole('alert')).textContent?.trim()).toBe('Preambles unavailable');
		const retry = screen.getByRole('button', { name: 'Refresh' });
		const edit = screen.getByRole('button', { name: 'Edit preambles' }) as HTMLButtonElement;
		expect(edit.disabled).toBe(true);

		await fireEvent.click(retry);

		expect(await screen.findByText('Recovered default')).toBeTruthy();
		expect(edit.disabled).toBe(false);
		expect(screen.queryByRole('button', { name: 'Refresh' })).toBeNull();
	});

	it('returns focus to Choose folder after closing the mobile browser without refocusing a validated prompt', async () => {
		stubMatchMedia(true);
		const prompt = await renderSubmittableForm(vi.fn());
		const chooseFolder = screen.getByRole('button', { name: 'Choose folder' });
		chooseFolder.focus();
		await fireEvent.click(chooseFolder);
		const filter = await screen.findByRole('textbox', { name: 'Filter directories...' });
		filter.focus();
		await fireEvent.keyDown(filter, { key: 'Escape' });
		await waitFor(() => expect(screen.queryByRole('dialog', { name: 'Select Directory' })).toBeNull());
		await waitFor(() => expect(document.activeElement).toBe(chooseFolder));
		expect(prompt.value).toBe('first line');
	});

	it('keeps project chooser focus after the initial prompt focus has been delivered', async () => {
		stubMatchMedia(false);
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(makeSnapshot());
		vi.useFakeTimers();
		try {
			render(NewChatFormTestHost);
			await vi.advanceTimersByTimeAsync(0);
			const prompt = screen.getByPlaceholderText('How can I help you today?');
			expect(document.activeElement).toBe(prompt);
			const path = screen.getByRole('button', { name: 'Choose folder' });
			path.focus();
			await vi.advanceTimersByTimeAsync(50);
			expect(document.activeElement).toBe(path);
		} finally {
			cleanup();
			vi.useRealTimers();
		}
	});

	it('does not submit on Enter on mobile (Enter inserts a newline)', async () => {
		stubMatchMedia(true);
		const onStartChat = vi.fn();
		const messageInput = await renderSubmittableForm(onStartChat);

		const notPrevented = await fireEvent.keyDown(messageInput, { key: 'Enter' });

		expect(onStartChat).not.toHaveBeenCalled();
		expect(notPrevented).toBe(true);
	});

	it('submits on Enter on desktop', async () => {
		stubMatchMedia(false);
		const onStartChat = vi.fn();
		const messageInput = await renderSubmittableForm(onStartChat);

		await fireEvent.keyDown(messageInput, { key: 'Enter' });

		expect(onStartChat).toHaveBeenCalledTimes(1);
		expect(onStartChat.mock.calls[0]?.[1]).toBe(PROSPECTIVE_CHAT_ID);
	});

	it('blocks click and Enter after the selected endpoint disappears', async () => {
		stubMatchMedia(false);
		validate.mockResolvedValue({ valid: true, isGitRepo: false });
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(
			makeSnapshot({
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
		const pending = deferred<Awaited<ReturnType<typeof settingsApi.getRemoteSettings>>>();
		vi.mocked(settingsApi.getRemoteSettings).mockReturnValueOnce(pending.promise);

		const { container } = render(NewChatFormTestHost);

		const projectPathInput = screen.getByRole('button', { name: 'Choose folder', hidden: true });
		const messageInput = screen.getByPlaceholderText('How can I help you today?');
		const hiddenFormContainer = container.querySelector(
			'[data-slot="new-chat-form-content"][aria-hidden="true"]',
		);

		expect(screen.getByRole('status', { name: 'Loading chat defaults...' })).toBeTruthy();
		expect(hiddenFormContainer).toBeTruthy();
		expect(hiddenFormContainer?.contains(projectPathInput)).toBe(true);
		expect(hiddenFormContainer?.contains(messageInput)).toBe(true);

		pending.resolve(
			makeSnapshot({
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
		const pending = deferred<Awaited<ReturnType<typeof settingsApi.getRemoteSettings>>>();
		vi.mocked(settingsApi.getRemoteSettings).mockReturnValueOnce(pending.promise);

		render(NewChatFormTestHost);

		const messageInput = screen.getByPlaceholderText('How can I help you today?');
		expect(messageInput.parentElement?.className).not.toContain('pb-1.5');
	});

	it('renders agent thinking as a toolbar button instead of a combobox', async () => {
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(
			makeSnapshot({ paths: { recentProjectPaths: ['/workspace/project'] } }),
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
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(makeSnapshot({
			paths: { recentProjectPaths: ['/workspace/project'], pinnedProjectPaths: ['/workspace/other'] },
		}));
		const onStartChat = vi.fn();
		render(NewChatFormTestHost, { onStartChat });
		const prompt = await screen.findByPlaceholderText('How can I help you today?');
		await fireEvent.input(prompt, { target: { value: 'Synthetic first message' } });
		const send = screen.getByRole<HTMLButtonElement>('button', { name: 'Start session' });
		await waitFor(() => expect(send.disabled).toBe(false));
		const validation = deferred<ValidateStartResponse>();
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
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(makeSnapshot({
			paths: { recentProjectPaths: ['/workspace/project'], pinnedProjectPaths: ['/workspace/other'] },
		}));
		let executors!: ExecutorsStore;
		render(NewChatFormTestHost, { onExecutors: (store) => { executors = store; } });
		const validatedFolder = 'This folder has no Git worktrees. New chats will use this folder.';
		await screen.findByText(validatedFolder);
		const pin = screen.getByRole('button', { name: '/workspace/other' });
		const validation = deferred<ValidateStartResponse>();
		validate.mockClear().mockReturnValue(validation.promise);
		pin.focus();
		executors.applySnapshot([{ ...localExecutor, instanceId: 'discovered-instance' }]);
		await waitFor(() => expect(validate).toHaveBeenCalledWith('/workspace/project', { executorId: 'local' }));
		validation.resolve({ valid: true, isGitRepo: false });
		await screen.findByText(validatedFolder);
		expect(document.activeElement).toBe(pin);
	});

	it('shows a spinner while pinned project path persistence is pending', async () => {
		stubMatchMedia(false);
		validate.mockResolvedValue({ valid: true, isGitRepo: false });
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(
			makeSnapshot({ paths: { recentProjectPaths: ['/workspace/project'] } }),
		);
		const pending = deferred<Awaited<ReturnType<typeof settingsApi.updateRemoteSettings>>>();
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

		const toggleButton = screen.getByRole('button', { name: 'Project actions: /workspace/project' });
		expect(screen.getByRole('button', { name: '/workspace/project' })).toBeTruthy();
		await fireEvent.click(toggleButton);
		await fireEvent.click(await screen.findByRole('menuitem', { name: /^Pin$/ }));

		const projectPathInput = screen.getByRole('button', { name: 'Choose folder' }) as HTMLButtonElement;
		expect(toggleButton.getAttribute('aria-busy')).toBe('true');
		expect(toggleButton.querySelector('.animate-spin')).toBeTruthy();
		expect(projectPathInput.disabled).toBe(true);
		expect(
			(screen.getByRole('button', { name: '/workspace/project' }) as HTMLButtonElement).disabled,
		).toBe(true);
		expect(startButton.disabled).toBe(false);

		await fireEvent.click(startButton);
		expect(onStartChat).toHaveBeenCalledTimes(1);

		pending.resolve({
			success: true,
			settings: makeSnapshot({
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

	it('retains radio identity, focus and the prompt while validating a selected worktree', async () => {
		stubMatchMedia(false);
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(
			makeSnapshot({ paths: { recentProjectPaths: ['C:\\repo'] }, projectBasePath: 'C:/' }),
		);
		validate.mockResolvedValue({ valid: true, isGitRepo: true });
		vi.mocked(gitApi.getGitWorktrees).mockResolvedValue({
			...localScope,
			worktrees: [
				{
					name: 'main',
					path: 'C:/repo',
					branch: 'main',
					isCurrent: true,
					isMain: true,
					isPathMissing: false,
					lastModifiedAt: null,
				},
				{
					name: 'feature',
					path: 'C:/feature',
					branch: 'feature',
					isCurrent: false,
					isMain: false,
					isPathMissing: false,
					lastModifiedAt: null,
				},
				{
					name: 'missing',
					path: 'C:/missing',
					branch: 'missing',
					isCurrent: false,
					isMain: false,
					isPathMissing: true,
					lastModifiedAt: null,
				},
			],
		});
		render(NewChatFormTestHost);
		const main = await screen.findByRole('radio', { name: /main.*Main checkout/ });
		expect(main).toHaveProperty('checked', true);
		expect(screen.queryByRole('textbox', { name: 'Project Path' })).toBeNull();
		expect(screen.getByRole('radio', { name: /missing/ })).toHaveProperty('disabled', true);
		const prompt = screen.getByPlaceholderText<HTMLTextAreaElement>('How can I help you today?');
		await fireEvent.input(prompt, { target: { value: 'Preserve this draft' } });
		const pending = deferred<ValidateStartResponse>();
		validate.mockReturnValueOnce(pending.promise);
		const feature = screen.getByRole('radio', { name: /feature/ });
		feature.focus();
		await fireEvent.click(feature);
		expect(screen.getByRole('radio', { name: /feature/ })).toBe(feature);
		expect(feature).toHaveProperty('checked', true);
		expect(document.activeElement).toBe(feature);
		expect(screen.getByRole('button', { name: 'Start session' })).toHaveProperty('disabled', true);
		pending.resolve({ valid: true, isGitRepo: true });
		await waitFor(() =>
			expect(screen.getByRole('button', { name: 'Start session' })).toHaveProperty(
				'disabled',
				false,
			),
		);
		expect(document.activeElement).toBe(feature);
		expect(prompt.value).toBe('Preserve this draft');
		expect(gitApi.getGitWorktrees).toHaveBeenCalledOnce();
	});

	it('shows Git unavailability during bulk loss and reloads only on the selected executor', async () => {
		const remote = { ...remoteExecutor, executorServices: localExecutor.executorServices };
		validate.mockResolvedValue({ valid: true, isGitRepo: true });
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(
			makeSnapshot({
				paths: {
					byExecutor: {
						[remote.id]: {
							defaultPath: '/worker/project',
							pinnedPaths: ['/worker/project'],
							recentPaths: [],
						},
					},
				},
				recentAgentSettings: [
					{
						agentId: 'claude',
						model: 'opus',
						executorId: remote.id,
						apiProviderId: null,
						modelEndpointId: null,
						modelProtocol: null,
					},
				],
			}),
		);
		vi.mocked(gitApi.getGitWorktrees).mockResolvedValue({
			executorId: remoteExecutor.id,
			instanceId: remoteExecutor.instanceId,
			worktrees: [
				{
					name: 'main',
					path: '/worker/project',
					branch: 'main',
					isCurrent: true,
					isMain: true,
					isPathMissing: false,
					lastModifiedAt: null,
				},
			],
		});
		let executors!: ExecutorsStore;
		render(NewChatFormTestHost, {
			executorSnapshots: [localExecutor, remote],
			onExecutors: (store) => {
				executors = store;
			},
		});
		await screen.findByRole('radio', { name: /main/ });
		executors.applySnapshot([
			localExecutor,
			{ ...remote, bulk: { availability: 'offline', lastError: null } },
		]);
		await screen.findByText('Git unavailable');
		expect(screen.queryByRole('radio')).toBeNull();
		expect(
			screen.queryByText('This folder has no Git worktrees. New chats will use this folder.'),
		).toBeNull();
		executors.applySnapshot([localExecutor, remote]);
		await screen.findByRole('radio', { name: /main/ });
		expect(
			vi
				.mocked(gitApi.getGitWorktrees)
				.mock.calls.every(([target]) => target.executorId === remote.id),
		).toBe(true);
		executors.applySnapshot([localExecutor, { ...remote, availability: 'offline' }]);
		await screen.findByText('Worktrees are unavailable while this executor is offline.');
	});

	it('offers a retry after worktree discovery fails without losing the draft', async () => {
		validate.mockResolvedValue({ valid: true, isGitRepo: true });
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(
			makeSnapshot({ paths: { recentProjectPaths: ['/workspace/project'] } }),
		);
		vi.mocked(gitApi.getGitWorktrees)
			.mockRejectedValueOnce(new Error('Synthetic discovery failure'))
			.mockResolvedValueOnce({ ...localScope, worktrees: [] });
		render(NewChatFormTestHost);
		const prompt = screen.getByPlaceholderText<HTMLTextAreaElement>('How can I help you today?');
		await fireEvent.input(prompt, { target: { value: 'Keep this draft during retry' } });
		await screen.findByText('Failed to load worktrees.');
		await fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
		await screen.findByText('No worktrees were found for this project.');
		expect(prompt.value).toBe('Keep this draft during retry');
	});

	it('shows worktrees inline without a redundant picker button', async () => {
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(
			makeSnapshot({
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

		expect(await screen.findByRole('radio', { name: /main/ })).toBeTruthy();
		expect(screen.queryByRole('button', { name: 'Select a different worktree' })).toBeNull();
		expect(screen.queryByRole('dialog', { name: 'Select worktree' })).toBeNull();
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
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(makeSnapshot({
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
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(makeSnapshot({
			recentAgentSettings: [{
				executorId: localExecutor.id, agentId: 'antigravity', model: 'local-only',
				apiProviderId: null, modelEndpointId: null, modelProtocol: null,
			}],
			paths: { byExecutor: { [remoteExecutor.id]: { recentPaths: [], pinnedPaths: ['/worker/project'] } } },
		}));
		render(NewChatFormTestHost, { catalog, executorSnapshots: [localExecutor, remoteExecutor] });
		await screen.findByRole('button', { name: 'Antigravity Local model' });
		await fireEvent.click(screen.getByRole('button', { name: 'Worker: /worker/project' }));
		expect(await screen.findByRole('button', { name: 'Antigravity Default' })).toBeTruthy();
	});

	it('opens the model selector at recents when multiple recent targets exist', async () => {
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(
			makeSnapshot({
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
			makeSnapshot({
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
			makeSnapshot({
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
			makeSnapshot({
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
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(makeSnapshot());

		render(NewChatFormTestHost);

		await waitFor(() => {
			expect(screen.queryByRole('status', { name: 'Loading chat defaults...' })).toBeNull();
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Claude Opus' }));

		const listbox = await screen.findByRole('listbox', { name: 'Model' });
		expect(listbox).toBeTruthy();
		expect(screen.queryByText('Recent models')).toBeNull();
	});

	it('expands /snippet for review before starting a new chat', async () => {
		stubMatchMedia(false);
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
		const onStartChat = vi.fn();
		const messageInput = await renderSubmittableForm(onStartChat);
		await fireEvent.input(messageInput, { target: { value: '/snippet review the API' } });

		const start = screen.getByRole('button', { name: 'Start session' });
		start.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true }));
		expect(document.activeElement).toBe(messageInput);

		await waitFor(() => expect(messageInput.value).toBe('Review the API in /workspace/project'));
		expect(onStartChat).not.toHaveBeenCalled();
		expect(snippetsApi.expandSnippet).toHaveBeenCalledWith(
			{
				shortName: 'review',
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
		await inputAtCaret(messageInput, 'Before ;;manual after', 'Before ;;manual'.length);
		await fireEvent.click(await screen.findByRole('option', { name: /^manual\b/ }));

		await waitFor(() =>
			expect(messageInput.value).toBe(
				`Before Literal {{arguments}} for ${PROSPECTIVE_CHAT_ID} after`,
			),
		);
		expect(screen.queryByRole('textbox', { name: 'Arguments' })).toBeNull();
		expect(snippetsApi.expandSnippet).not.toHaveBeenCalled();
		expect(onStartChat).not.toHaveBeenCalled();
	});

	it('mints the prospective ID lazily and retains it with the draft on a new open request', async () => {
		stubMatchMedia(false);
		vi.mocked(clientChatId.createClientChatId)
			.mockReset()
			.mockReturnValueOnce(PROSPECTIVE_CHAT_ID)
			.mockReturnValueOnce(RESEEDED_CHAT_ID);
		vi.mocked(snippetsApi.expandSnippet).mockResolvedValueOnce({
			success: true,
			source: 'snippet',
			sourceId: 'snippet-review',
			sourceUpdatedAt: '2026-01-01T00:00:00.000Z',
			shortName: 'review',
			contextExecutorId: 'local',
			contextProjectPath: '/workspace/project',
			expandedText: 'expanded prompt',
		});
		const onStartChat = vi.fn();
		const messageInput = await renderSubmittableForm(onStartChat);

		await fireEvent.input(messageInput, { target: { value: '/snippet review first' } });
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
		const pending = deferred<Awaited<ReturnType<typeof snippetsApi.expandSnippet>>>();
		vi.mocked(snippetsApi.expandSnippet).mockReturnValueOnce(pending.promise);
		const onStartChat = vi.fn();
		const messageInput = await renderSubmittableForm(onStartChat);
		await fireEvent.input(messageInput, { target: { value: '/snippet review stale ID' } });
		await fireEvent.keyDown(messageInput, { key: 'Enter' });
		await screen.findByRole('button', { name: 'Expanding snippet' });

		await fireEvent.click(screen.getByTestId('reseed-new-chat'));
		const replacementInput = screen.getByPlaceholderText<HTMLTextAreaElement>('How can I help you today?');
		await fireEvent.input(replacementInput, { target: { value: 'after reseed' } });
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
		expect(replacementInput.value).toBe('after reseed');
		await waitFor(() => {
			expect(
				(screen.getByRole('button', { name: 'Start session' }) as HTMLButtonElement).disabled,
			).toBe(false);
		});
		await fireEvent.keyDown(replacementInput, { key: 'Enter' });

		expect(snippetsApi.expandSnippet).toHaveBeenCalledWith(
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

	it('distinguishes omitted slash arguments from an explicit empty value', async () => {
		stubMatchMedia(false);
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
		const messageInput = await renderSubmittableForm(vi.fn());

		await fireEvent.input(messageInput, { target: { value: '/s review' } });
		await fireEvent.keyDown(messageInput, { key: 'Enter' });
		await waitFor(() => expect(messageInput.value).toBe('expanded'));
		await fireEvent.input(messageInput, { target: { value: '/s review ' } });
		await fireEvent.keyDown(messageInput, { key: 'Enter' });
		await waitFor(() => expect(messageInput.value).toBe('expanded'));

		expect(snippetsApi.expandSnippet).toHaveBeenNthCalledWith(
			1,
			{
				shortName: 'review',
				arguments: { type: 'default' },
				context: {
					type: 'new-chat',
					executorId: 'local',
					chatId: PROSPECTIVE_CHAT_ID,
					projectPath: '/workspace/project',
				},
			},
			expect.objectContaining({ signal: expect.any(AbortSignal) }),
		);
		expect(snippetsApi.expandSnippet).toHaveBeenNthCalledWith(
			2,
			{
				shortName: 'review',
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

	it('opens from an inline trigger and replaces the captured span in the first message', async () => {
		stubMatchMedia(false);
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
		const onStartChat = vi.fn();
		const messageInput = await renderSubmittableForm(onStartChat, {
			snippetTemplate: 'Expanded {{project_path}}',
		});
		const source = 'Before ;;review after';

		await inputAtCaret(messageInput, source, 'Before ;;review'.length);
		const search = (await screen.findByRole('combobox', {
			name: 'Search snippets',
		})) as HTMLInputElement;
		expect(search.value).toBe('review');
		await fireEvent.click(screen.getByRole('option', { name: /^review\b/ }));

		await waitFor(() => expect(messageInput.value).toBe('Before EXPANDED after'));
		expect(messageInput.selectionStart).toBe('Before EXPANDED'.length);
		expect(onStartChat).not.toHaveBeenCalled();
		expect(snippetsApi.expandSnippet).toHaveBeenCalledWith(
			{
				shortName: 'review',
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

	it.each(['conversation', 'literal'] as const)('inserts an explicit snippet into a new %s draft', async (executionPolicy) => {
		stubMatchMedia(false);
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
		const messageInput = await renderSubmittableForm(vi.fn(), {
			snippetDefaultArguments: 'saved default',
			executionPolicy,
		});
		await fireEvent.input(messageInput, { target: { value: 'Before replace after' } });
		messageInput.setSelectionRange(7, 14);
		await fireEvent.click(screen.getByRole('button', { name: 'Add to prompt' }));
		await fireEvent.click(await screen.findByRole('menuitem', { name: /Snippets/ }));
		await fireEvent.click(await screen.findByRole('option', { name: /^review/ }));
		const argumentsInput = (await screen.findByRole('textbox', {
			name: 'Arguments',
		})) as HTMLTextAreaElement;
		expect(argumentsInput.value).toBe('saved default');
		await fireEvent.keyDown(argumentsInput, { key: 'Enter' });

		await waitFor(() => expect(messageInput.value).toBe('Before EXPANDED after'));
		expect(snippetsApi.expandSnippet).toHaveBeenCalledWith(
			{
				shortName: 'review',
				arguments: { type: 'value', value: 'saved default' },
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

	it('preserves the invocation and reports a failed expansion', async () => {
		stubMatchMedia(false);
		vi.mocked(snippetsApi.expandSnippet).mockRejectedValueOnce(new Error('server unavailable'));
		const onStartChat = vi.fn();
		const messageInput = await renderSubmittableForm(onStartChat);
		await fireEvent.input(messageInput, { target: { value: '/snippet review keep this' } });

		await fireEvent.keyDown(messageInput, { key: 'Enter' });

		await screen.findByText('Snippet expansion failed: server unavailable');
		expect(messageInput.value).toBe('/snippet review keep this');
		expect(messageInput.readOnly).toBe(false);
		expect(onStartChat).not.toHaveBeenCalled();
	});

	it.each([
		['source', { source: 'preamble' as const, sourceId: 'snippet-review' }],
		['ID', { source: 'snippet' as const, sourceId: 'replacement-review' }],
	])('rejects a menu expansion when the selected snippet %s changed', async (_change, identity) => {
		stubMatchMedia(false);
		vi.mocked(snippetsApi.expandSnippet).mockResolvedValueOnce({
			success: true,
			...identity,
			sourceUpdatedAt: '2026-01-01T00:00:00.000Z',
			shortName: 'review',
			contextExecutorId: 'local',
			contextProjectPath: '/workspace/project',
			expandedText: 'must not apply',
		});
		const onStartChat = vi.fn();
		const messageInput = await renderSubmittableForm(onStartChat);
		await fireEvent.input(messageInput, { target: { value: 'Keep this draft' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Add to prompt' }));
		await fireEvent.click(await screen.findByRole('menuitem', { name: /Snippets/ }));
		await fireEvent.click(await screen.findByRole('option', { name: /^review/ }));
		const argumentsInput = await screen.findByRole('textbox', { name: 'Arguments' });
		await fireEvent.input(argumentsInput, { target: { value: 'new chat draft' } });
		await fireEvent.keyDown(argumentsInput, { key: 'Enter' });

		await screen.findByText('That snippet changed. Select it again.');
		await waitFor(() => expect(screen.getByTestId('snippet-load-count').textContent).toBe('2'));
		expect(messageInput.value).toBe('Keep this draft');
		expect(onStartChat).not.toHaveBeenCalled();
	});

	it('rejects a menu expansion when the selected snippet was edited in place', async () => {
		stubMatchMedia(false);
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
		const onStartChat = vi.fn();
		const messageInput = await renderSubmittableForm(onStartChat);
		await fireEvent.input(messageInput, { target: { value: 'Keep this draft' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Add to prompt' }));
		await fireEvent.click(await screen.findByRole('menuitem', { name: /Snippets/ }));
		await fireEvent.click(await screen.findByRole('option', { name: /^review/ }));
		const argumentsInput = await screen.findByRole('textbox', { name: 'Arguments' });
		await fireEvent.input(argumentsInput, { target: { value: 'new chat draft' } });
		await fireEvent.keyDown(argumentsInput, { key: 'Enter' });

		await screen.findByText('That snippet changed. Select it again.');
		await waitFor(() => expect(screen.getByTestId('snippet-load-count').textContent).toBe('2'));
		expect(messageInput.value).toBe('Keep this draft');
		expect(onStartChat).not.toHaveBeenCalled();
	});

	it('explains and blocks palette insertion when no project path is set', async () => {
		stubMatchMedia(false);
		const onStartChat = vi.fn();
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(makeSnapshot({ projectBasePath: '' }));
		render(NewChatFormTestHost, { onStartChat });
		await waitFor(() => expect(screen.queryByRole('status', { name: 'Loading chat defaults...' })).toBeNull());
		const messageInput = screen.getByPlaceholderText('How can I help you today?') as HTMLTextAreaElement;
		await fireEvent.input(messageInput, { target: { value: 'Keep this draft' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Add to prompt' }));
		await fireEvent.click(await screen.findByRole('menuitem', { name: /Snippets/ }));
		await screen.findByText('Set a project path to insert snippets');
		const option = screen.getByRole('option', { name: /^review/ });
		expect(option.getAttribute('aria-disabled')).toBe('true');
		await fireEvent.click(option);

		expect(screen.getByRole('dialog', { name: 'Insert Snippet' })).toBeTruthy();
		expect(snippetsApi.expandSnippet).not.toHaveBeenCalled();
		expect(messageInput.value).toBe('Keep this draft');
		expect(onStartChat).not.toHaveBeenCalled();
	});

	it('keeps the focused composer action when path validation finishes', async () => {
		stubMatchMedia(false);
		await renderSubmittableForm(vi.fn());
		const validation = deferred<ValidateStartResponse>();
		validate.mockClear().mockReturnValueOnce(validation.promise);
		await fireEvent.click(screen.getByRole('button', { name: 'Choose folder' }));
		await fireEvent.input(screen.getByRole('textbox', { name: 'Project Path' }), {
			target: { value: '/workspace/next' },
		});
		await waitFor(() => expect(validate).toHaveBeenCalled());
		await fireEvent.click(screen.getByRole('button', { name: 'Add to prompt' }));
		const snippets = await screen.findByRole('menuitem', { name: /Snippets/ });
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
		const pendingValidation = deferred<ValidateStartResponse>();
		const validationCallCount = validate.mock.calls.length;
		validate.mockReturnValueOnce(pendingValidation.promise);
		await chooseProject('/workspace/next');
		await fireEvent.click(screen.getByRole('button', { name: 'Add to prompt' }));
		await fireEvent.click(await screen.findByRole('menuitem', { name: /Snippets/ }));
		await fireEvent.click(await screen.findByRole('option', { name: /^review/ }));
		const argumentsInput = await screen.findByRole('textbox', { name: 'Arguments' });
		await waitFor(() =>
			expect(validate).toHaveBeenCalledTimes(validationCallCount + 1),
		);

		pendingValidation.resolve({ valid: true, isGitRepo: false });
		await pendingValidation.promise;
		await new Promise((resolve) => setTimeout(resolve, 0));
		await waitFor(() => expect(document.activeElement).toBe(argumentsInput));
		expect(screen.getByRole('dialog', { name: 'Arguments for /snippet review' })).toBeTruthy();
	});

	it('cancels a pending snippet when the execution policy becomes literal', async () => {
		stubMatchMedia(false);
		const pending = deferred<Awaited<ReturnType<typeof snippetsApi.expandSnippet>>>();
		vi.mocked(snippetsApi.expandSnippet).mockReturnValueOnce(pending.promise);
		validate.mockResolvedValue({ valid: true, isGitRepo: false });
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(
			makeSnapshot({ paths: { recentProjectPaths: ['/workspace/project'] } }),
		);
		const { rerender } = render(NewChatFormTestHost);
		await waitFor(() => expect(screen.queryByRole('status', { name: 'Loading chat defaults...' })).toBeNull());
		const input = screen.getByPlaceholderText<HTMLTextAreaElement>('How can I help you today?');
		await fireEvent.input(input, { target: { value: '/snippet review source' } });
		await waitFor(() => expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Start session' }).disabled).toBe(false));
		await fireEvent.keyDown(input, { key: 'Enter' });
		await waitFor(() => expect(snippetsApi.expandSnippet).toHaveBeenCalledOnce());
		await rerender({ executionPolicy: 'literal' });
		await waitFor(() => expect(vi.mocked(snippetsApi.expandSnippet).mock.calls[0][1]?.signal?.aborted).toBe(true));
		pending.resolve({ success: true, source: 'snippet', sourceId: 'snippet-review',
			sourceUpdatedAt: '2026-01-01T00:00:00.000Z', shortName: 'review',
			contextExecutorId: 'local', contextProjectPath: '/workspace/project', expandedText: 'Must not apply' });
		await pending.promise;
		expect(input.value).toBe('/snippet review source');
	});

	it.each(['conversation', 'literal'] as const)('blocks unsupported attachments regardless of input policy: %s', async (executionPolicy) => {
		const source = 'printf command';
		stubMatchMedia(false);
		validate.mockResolvedValue({ valid: true, isGitRepo: false });
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(
			makeSnapshot({ paths: { recentProjectPaths: ['/workspace/project'] } }),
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
		const pending = deferred<Awaited<ReturnType<typeof snippetsApi.expandSnippet>>>();
		vi.mocked(snippetsApi.expandSnippet).mockReturnValueOnce(pending.promise);
		const onStartChat = vi.fn();
		const messageInput = await renderSubmittableForm(onStartChat);
		await fireEvent.input(messageInput, { target: { value: '/snippet review old path' } });
		await fireEvent.keyDown(messageInput, { key: 'Enter' });
		await screen.findByRole('button', { name: 'Expanding snippet' });

		await chooseProject('/workspace/other');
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
		expect(messageInput.value).toBe('/snippet review old path');
		expect(onStartChat).not.toHaveBeenCalled();
	});

	it('keeps the composer editable and cancels a pending expansion when the user types', async () => {
		stubMatchMedia(false);
		const pending = deferred<Awaited<ReturnType<typeof snippetsApi.expandSnippet>>>();
		vi.mocked(snippetsApi.expandSnippet).mockReturnValueOnce(pending.promise);
		const onStartChat = vi.fn();
		const messageInput = await renderSubmittableForm(onStartChat);
		await fireEvent.input(messageInput, { target: { value: 'Keep this draft' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Add to prompt' }));
		await fireEvent.click(await screen.findByRole('menuitem', { name: /Snippets/ }));
		await fireEvent.click(await screen.findByRole('option', { name: /^review/ }));
		const argumentsInput = await screen.findByRole('textbox', { name: 'Arguments' });
		await fireEvent.input(argumentsInput, { target: { value: 'cancellable' } });
		await fireEvent.keyDown(argumentsInput, { key: 'Enter' });
		await screen.findByRole('button', { name: 'Expanding snippet' });
		expect(document.activeElement).toBe(messageInput);
		expect(messageInput.readOnly).toBe(false);
		const pendingEnter = new KeyboardEvent('keydown', {
			key: 'Enter',
			bubbles: true,
			cancelable: true,
		});
		messageInput.dispatchEvent(pendingEnter);
		expect(pendingEnter.defaultPrevented).toBe(true);

		await fireEvent.input(messageInput, { target: { value: 'User edit wins' } });
		expect(messageInput.value).toBe('User edit wins');
		expect(messageInput.readOnly).toBe(false);
		expect(onStartChat).not.toHaveBeenCalled();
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
		expect(messageInput.value).toBe('User edit wins');
	});

	it('accepts a pasted image and cancels a pending expansion', async () => {
		stubMatchMedia(false);
		const pending = deferred<Awaited<ReturnType<typeof snippetsApi.expandSnippet>>>();
		vi.mocked(snippetsApi.expandSnippet).mockReturnValueOnce(pending.promise);
		const onStartChat = vi.fn();
		const messageInput = await renderSubmittableForm(onStartChat);
		await fireEvent.input(messageInput, { target: { value: 'Keep this draft' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Add to prompt' }));
		await fireEvent.click(await screen.findByRole('menuitem', { name: /Snippets/ }));
		await fireEvent.click(await screen.findByRole('option', { name: /^review/ }));
		const argumentsInput = await screen.findByRole('textbox', { name: 'Arguments' });
		await fireEvent.input(argumentsInput, { target: { value: 'cancellable' } });
		await fireEvent.keyDown(argumentsInput, { key: 'Enter' });
		await screen.findByRole('button', { name: 'Expanding snippet' });

		const attachment = new File(['image'], 'pasted.png', { type: 'image/png' });
		await fireEvent.paste(messageInput, {
			clipboardData: {
				items: [{ kind: 'file', type: 'image/png', getAsFile: () => attachment }],
			},
		});

		expect(screen.getByRole('button', { name: 'Remove attachment pasted.png' })).toBeTruthy();
		expect(document.querySelector('[data-slot="composer-attachment-preview"]')?.classList.contains('rounded-lg')).toBe(true);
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
		expect(messageInput.value).toBe('Keep this draft');
		expect(onStartChat).not.toHaveBeenCalled();
	});

	it('ignores an unsupported pasted image without cancelling a pending expansion', async () => {
		stubMatchMedia(false);
		const pending = deferred<Awaited<ReturnType<typeof snippetsApi.expandSnippet>>>();
		vi.mocked(snippetsApi.expandSnippet).mockReturnValueOnce(pending.promise);
		const onStartChat = vi.fn();
		const messageInput = await renderSubmittableForm(onStartChat, { supportsImages: false });
		await fireEvent.input(messageInput, { target: { value: 'Keep this draft' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Add to prompt' }));
		await fireEvent.click(await screen.findByRole('menuitem', { name: /Snippets/ }));
		await fireEvent.click(await screen.findByRole('option', { name: /^review/ }));
		const argumentsInput = await screen.findByRole('textbox', { name: 'Arguments' });
		await fireEvent.input(argumentsInput, { target: { value: 'still running' } });
		await fireEvent.keyDown(argumentsInput, { key: 'Enter' });
		await screen.findByRole('button', { name: 'Expanding snippet' });

		const attachment = new File(['image'], 'unsupported.png', { type: 'image/png' });
		await fireEvent.paste(messageInput, {
			clipboardData: {
				items: [{ kind: 'file', type: 'image/png', getAsFile: () => attachment }],
			},
		});

		expect(screen.queryByRole('button', { name: 'Remove attachment unsupported.png' })).toBeNull();
		const expansionOptions = vi.mocked(snippetsApi.expandSnippet).mock.calls[0]?.[1];
		expect(expansionOptions?.signal?.aborted).toBe(false);
		pending.resolve({
			success: true,
			source: 'snippet',
			sourceId: 'snippet-review',
			sourceUpdatedAt: '2026-01-01T00:00:00.000Z',
			shortName: 'review',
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
		const pending = deferred<Awaited<ReturnType<typeof snippetsApi.expandSnippet>>>();
		vi.mocked(snippetsApi.expandSnippet).mockReturnValueOnce(pending.promise);
		const onStartChat = vi.fn();
		const messageInput = await renderSubmittableForm(onStartChat);
		await fireEvent.input(messageInput, { target: { value: '/snippet review cancel this' } });
		await fireEvent.keyDown(messageInput, { key: 'Enter' });
		await screen.findByRole('button', { name: 'Expanding snippet' });

		const permissionButton = screen.getByRole('button', { name: 'Permission mode: Default' });
		expect(permissionButton).toBeTruthy();
		if (!permissionButton) throw new Error('Missing permission control');
		permissionButton.focus();
		await fireEvent.keyDown(permissionButton, { key: 'Escape' });

		expect(messageInput.value).toBe('/snippet review cancel this');
		expect(messageInput.readOnly).toBe(false);
		expect(onStartChat).not.toHaveBeenCalled();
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
		expect(messageInput.value).toBe('/snippet review cancel this');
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
		await fireEvent.click(await screen.findByRole('option', { name: /^review\b/ }));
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
		expect(snippetsApi.expandSnippet).not.toHaveBeenCalled();
		expect(onStartChat).toHaveBeenCalledWith(
			expect.objectContaining({ firstMessage: `Draft next for ${PROSPECTIVE_CHAT_ID}` }),
			PROSPECTIVE_CHAT_ID,
		);
	});
});


describe('New Chat saved projects', () => {
	it('hides offline projects without changing their preferences and promotes a More selection without remounting other cards', async () => {
		validate.mockResolvedValue({ valid: true, isGitRepo: false });
		const snapshot = makeSnapshot({ paths: {
			recentProjectPaths: ['/local/a', '/local/b', '/local/c', '/local/d'],
			byExecutor: { [remoteExecutor.id]: { pinnedPaths: ['/worker/a', '/worker/b'], recentPaths: [] } },
		} });
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(snapshot);
		let executors!: ExecutorsStore;
		let settings!: RemoteSettingsStore;
		render(NewChatFormTestHost, { props: {
			executorSnapshots: [localExecutor, { ...remoteExecutor, availability: 'offline' }],
			onExecutors: store => { executors = store; },
			onRemoteSettings: store => { settings = store; },
		} });
		const projects = await screen.findByRole('region', { name: 'Saved and recent projects' });
		await waitFor(() => expect(projects.querySelectorAll('[data-slot="new-chat-project-card"]')).toHaveLength(4));
		expect(within(projects).queryByRole('button', { name: 'More' })).toBeNull();
		expect(screen.queryByRole('button', { name: 'Worker: /worker/a' })).toBeNull();
		expect(settings.snapshot?.paths.byExecutor?.[remoteExecutor.id]?.pinnedPaths).toEqual(['/worker/a', '/worker/b']);
		const retained = within(projects).getByRole('button', { name: '/local/a' });
		const prompt = screen.getByPlaceholderText('How can I help you today?') as HTMLTextAreaElement;
		await fireEvent.input(prompt, { target: { value: 'Retained overflow draft' } });
		executors.applySnapshot([localExecutor, remoteExecutor]);
		await waitFor(() => expect(projects.querySelectorAll('[data-slot="new-chat-project-card"]')).toHaveLength(5));
		const orderBeforeSelection = [...projects.querySelectorAll('[data-slot="new-chat-project-select"]')];
		await fireEvent.click(within(projects).getByRole('button', { name: '/local/c' }));
		expect([...projects.querySelectorAll('[data-slot="new-chat-project-select"]')]).toEqual(orderBeforeSelection);
		await fireEvent.click(within(projects).getByRole('button', { name: 'More' }));
		const more = await screen.findByLabelText('More projects');
		const overflow = within(more).getByRole('button', { name: 'Worker: /worker/b' });
		expect(within(more).queryByRole('button', { name: /^Project actions:/ })).toBeNull();
		await fireEvent.click(overflow);
		await waitFor(() => expect(screen.queryByLabelText('More projects')).toBeNull());
		const promoted = within(projects).getByRole('button', { name: 'Worker: /worker/b' });
		expect(projects.querySelector('[data-slot="new-chat-project-select"]')).toBe(promoted);
		expect(promoted.getAttribute('aria-pressed')).toBe('true');
		expect(within(projects).getByRole('button', { name: 'Project actions: Worker: /worker/b' })).toBeTruthy();
		expect(within(projects).getByRole('button', { name: '/local/a' })).toBe(retained);
		expect(projects.querySelectorAll('[data-slot="new-chat-project-card"]')).toHaveLength(5);
		expect(prompt.value).toBe('Retained overflow draft');
		await waitFor(() => expect(validate).toHaveBeenLastCalledWith('/worker/b', { executorId: remoteExecutor.id }));
		await waitFor(() => expect(document.activeElement).toBe(prompt));
		expect(settings.snapshot?.paths.byExecutor?.[remoteExecutor.id]?.pinnedPaths).toEqual(['/worker/a', '/worker/b']);
	});

	it.each([4, 5])('has no More control when %s projects fit in the visible list', async (count) => {
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(makeSnapshot({ paths: {
			recentProjectPaths: Array.from({ length: count }, (_, index) => '/project/' + index),
		} }));
		render(NewChatFormTestHost);
		const projects = await screen.findByRole('region', { name: 'Saved and recent projects' });
		await waitFor(() => expect(projects.querySelectorAll('[data-slot="new-chat-project-card"]')).toHaveLength(count));
		expect(within(projects).queryByRole('button', { name: 'More' })).toBeNull();
	});

	it('labels a saved Windows slash alias as Unpin consistently with its pinned icon', async () => {
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(makeSnapshot({
			paths: {
				pinnedProjectPaths: ['D:\\projects\\website'],
				recentProjectPaths: ['D:/projects/website'],
			},
		}));
		render(NewChatFormTestHost);
		const project = await screen.findByRole('button', { name: 'D:\\projects\\website' });
		const card = project.closest('[data-slot="new-chat-project-card"]')! as HTMLElement;
		expect(within(card).getByRole('img', { name: 'Pinned' })).toBeTruthy();
		await fireEvent.click(within(card).getByRole('button', { name: /^Project actions:/ }));
		expect(await screen.findByRole('menuitem', { name: 'Unpin' })).toBeTruthy();
		expect(screen.queryByRole('menuitem', { name: 'Pin' })).toBeNull();
	});

	it('shows saved project names and full paths from every executor without opening a picker', async () => {
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(
			makeSnapshot({
				paths: {
					pinnedProjectPaths: ['/workspace/atlas', 'D:\\projects\\website'],
					byExecutor: {
						[remoteExecutor.id]: { recentPaths: [], pinnedPaths: ['/worker/atlas'] },
					},
				},
			}),
		);
		render(NewChatFormTestHost, { props: { executorSnapshots: [localExecutor, remoteExecutor] } });
		await screen.findByRole('region', { name: 'Saved and recent projects' });
		const localPin = await screen.findByRole('button', { name: '/workspace/atlas' });
		expect(localPin.textContent).toContain('atlas');
		expect(localPin.textContent).toContain('/workspace/atlas');
		expect(screen.getByRole('button', { name: 'D:\\projects\\website' }).textContent).toContain('website');
		expect(screen.getByRole('button', { name: 'Worker: /worker/atlas' }).textContent).toContain('/worker/atlas');
	});

	it.each(['click', 'enter'] as const)('selects a recent-only folder and its owner while preserving the prompt before %s submission', async (submit) => {
		const chatsApi = await import('$lib/api/chats');
		vi.mocked(chatsApi.validateStart).mockResolvedValue({ valid: true, isGitRepo: false });
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(
			makeSnapshot({
				paths: {
						recentProjectPaths: ['/same'],
						pinnedProjectPaths: [],
						byExecutor: {
							[remoteExecutor.id]: { recentPaths: ['/same'], pinnedPaths: ['/worker/pin'] },
					},
				},
			}),
		);
		const onStartChat = vi.fn();
		render(NewChatFormTestHost, { props: { executorSnapshots: [localExecutor, remoteExecutor], onStartChat } });
		const localPin = await screen.findByRole('button', { name: '/same' });
		const remotePin = screen.getByRole('button', { name: 'Worker: /same' });
		const prompt = screen.getByPlaceholderText('How can I help you today?') as HTMLTextAreaElement;
		await fireEvent.input(prompt, { target: { value: 'Synthetic retained draft' } });
		expect(remotePin.getAttribute('aria-pressed')).toBe('false');
		await fireEvent.click(remotePin);
		await waitFor(() => expect(remotePin.getAttribute('aria-pressed')).toBe('true'));
		expect(localPin.getAttribute('aria-pressed')).toBe('false');
		expect(prompt.value).toBe('Synthetic retained draft');
		expect(onStartChat).not.toHaveBeenCalled();
		await waitFor(() =>
			expect(chatsApi.validateStart).toHaveBeenLastCalledWith('/same', { executorId: remoteExecutor.id }),
		);
		await waitFor(() => expect((screen.getByRole('button', { name: 'Start session' }) as HTMLButtonElement).disabled).toBe(false));
		if (submit === 'click') await fireEvent.click(screen.getByRole('button', { name: 'Start session' }));
		else await fireEvent.keyDown(prompt, { key: 'Enter' });
		expect(onStartChat).toHaveBeenCalledWith(
			expect.objectContaining({ executorId: remoteExecutor.id, projectPath: '/same', firstMessage: 'Synthetic retained draft' }),
			expect.any(String),
		);
	});

	it('updates live pins while hiding offline, disabled and removed owners without selecting Local', async () => {
		const snapshot = makeSnapshot({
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
				onExecutors: store => { executors = store; },
				onRemoteSettings: store => { settings = store; },
			},
		});
		await screen.findByRole('button', { name: '/local' });
		expect(screen.queryByRole('button', { name: 'Worker: /worker/pin' })).toBeNull();
		expect(screen.queryByRole('button', { name: '33333333-3333-4333-8333-333333333333: /removed' })).toBeNull();
		executors.applySnapshot([localExecutor, remoteExecutor]);
		const pin = await screen.findByRole('button', { name: 'Worker: /worker/pin' }) as HTMLButtonElement;
		expect(pin.disabled).toBe(false);
		executors.applySnapshot([localExecutor, { ...remoteExecutor, enabled: false }]);
		await waitFor(() => expect(screen.queryByRole('button', { name: 'Worker: /worker/pin' })).toBeNull());
		settings.applySnapshot({ ...snapshot, paths: { ...snapshot.paths, pinnedProjectPaths: ['/updated'] } });
		await screen.findByRole('button', { name: '/updated' });
		expect(screen.queryByRole('button', { name: '/local' })).toBeNull();
		executors.applySnapshot([localExecutor]);
		expect(screen.queryByRole('button', { name: remoteExecutor.id + ': /worker/pin' })).toBeNull();
		expect(settings.snapshot?.paths.byExecutor?.[remoteExecutor.id]?.pinnedPaths).toEqual(['/worker/pin']);
		expect(pin.getAttribute('aria-pressed')).not.toBe('true');
	});

	it('retains card identity and focuses the composer after the selected project validates', async () => {
		const chatsApi = await import('$lib/api/chats');
		vi.mocked(chatsApi.validateStart).mockResolvedValue({ valid: true, isGitRepo: false });
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(
			makeSnapshot({ paths: {
				pinnedProjectPaths: ['/local'],
				byExecutor: { [remoteExecutor.id]: { recentPaths: [], pinnedPaths: ['/worker/pin'] } },
			} }),
		);
		render(NewChatFormTestHost, { props: { executorSnapshots: [localExecutor, remoteExecutor] } });
		const pin = await screen.findByRole('button', { name: 'Worker: /worker/pin' });
		pin.focus();
		await fireEvent.click(pin);
		await waitFor(() => expect(pin.getAttribute('aria-pressed')).toBe('true'));
		expect(screen.getByRole('button', { name: 'Worker: /worker/pin' })).toBe(pin);
		expect(pin.isConnected).toBe(true);
		await tick();
		await waitFor(() => expect(document.activeElement).toBe(screen.getByPlaceholderText('How can I help you today?')));
	});

	it('keeps the selected folder pinnable when its final saved pin is removed', async () => {
		const snapshot = makeSnapshot({ paths: { pinnedProjectPaths: ['/local'] } });
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(snapshot);
		let settings!: RemoteSettingsStore;
		render(NewChatFormTestHost, { props: { onRemoteSettings: store => { settings = store; } } });
		const selected = await screen.findByRole('button', { name: '/local' });
		await fireEvent.click(selected);
		settings.applySnapshot({ ...snapshot, paths: { ...snapshot.paths, pinnedProjectPaths: [] } });
		await waitFor(() => expect(selected.getAttribute('aria-pressed')).toBe('true'));
		expect(screen.getByRole('button', { name: '/local' })).toBe(selected);
		expect(selected.parentElement?.querySelector('button[aria-label="Project actions: /local"]')).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Choose folder' })).toBeTruthy();
	});

	it('shows pin status only for pinned cards and removes a selected shortcut without changing its draft or target', async () => {
		stubMatchMedia(false);
		const chatsApi = await import('$lib/api/chats');
		vi.mocked(chatsApi.validateStart).mockResolvedValue({ valid: true, isGitRepo: false });
		vi.mocked(settingsApi.getRemoteSettings).mockResolvedValueOnce(makeSnapshot({
			paths: { pinnedProjectPaths: ['/workspace/project'], recentProjectPaths: ['/workspace/project', '/workspace/other'] },
		}));
		vi.mocked(settingsApi.removeProjectPathFromList).mockResolvedValueOnce({ success: true, settings: makeSnapshot({
			version: 2, paths: { recentProjectPaths: ['/workspace/other'] },
		}) });
		const onStartChat = vi.fn();
		render(NewChatFormTestHost, { props: { onStartChat } });
		const selected = await screen.findByRole('button', { name: '/workspace/project' });
		await fireEvent.click(selected);
		const prompt = screen.getByPlaceholderText('How can I help you today?');
		await fireEvent.input(prompt, { target: { value: 'Keep this draft' } });
		const selectedCard = selected.closest('[data-slot="new-chat-project-card"]') as HTMLElement;
		const otherCard = screen.getByRole('button', { name: '/workspace/other' }).closest('[data-slot="new-chat-project-card"]') as HTMLElement;
		expect(within(selectedCard).getByRole('img', { name: 'Pinned' })).toBeTruthy();
		expect(within(otherCard).queryByRole('img', { name: 'Pinned' })).toBeNull();
		expect(screen.queryByRole('button', { name: 'Unpin project path' })).toBeNull();
		await fireEvent.click(within(selectedCard).getByRole('button', { name: 'Project actions: /workspace/project' }));
		expect(await screen.findByRole('menuitem', { name: /^Unpin$/ })).toBeTruthy();
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Remove from list' }));
		await waitFor(() => expect(screen.queryByRole('button', { name: '/workspace/project' })).toBeNull());
		expect(screen.getByRole('button', { name: '/workspace/other' })).toBeTruthy();
		expect(settingsApi.removeProjectPathFromList).toHaveBeenCalledWith({
			executorId: 'local', projectPath: '/workspace/project',
		});
		expect((prompt as HTMLTextAreaElement).value).toBe('Keep this draft');
		await fireEvent.click(screen.getByRole('button', { name: 'Start session' }));
		expect(onStartChat).toHaveBeenCalledWith(expect.objectContaining({ projectPath: '/workspace/project', firstMessage: 'Keep this draft' }), PROSPECTIVE_CHAT_ID);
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
});
