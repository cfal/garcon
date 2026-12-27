import { tick } from 'svelte';
import { SvelteMap } from 'svelte/reactivity';
import * as context from '$lib/context';
import { fireEvent, render, screen } from '@testing-library/svelte';
import { describe, expect, it, vi } from 'vitest';
import type { WorktreePickerSession } from '$lib/git/targets/worktree-picker-session.svelte.js';
import type { NewChatFormState } from '$lib/chat/new-chat/new-chat-form-state.svelte.js';
import { ModelCatalogStore } from '$lib/agents/model-catalog-store.svelte';
import type { RemoteSettingsStore } from '$lib/stores/remote-settings.svelte';
import type { SessionAgentId } from '$lib/chat/sessions/chat-session-types';
import type { AppShellStore } from '$lib/stores/app-shell.svelte';

vi.mock(
	'$lib/components/model-selector/ComposerModelSelector.svelte',
	async () => import('./ComposerModelSelectorTestStub.svelte'),
);

const ScheduledNewChatComposerTestHost = (await import('./ScheduledNewChatComposerTestHost.svelte'))
	.default;

function makeStartup(modelSelectionError: string | null = null, executorId = 'local'): NewChatFormState {
	return {
		executorId,
		isLocalExecutor: executorId === 'local',
		gitAvailable: true,
		filesAvailable: true,
		agentId: 'claude',
		modelValue: 'opus',
		modelSelectionTarget: null,
		modelSelectionError,
		projectPath: '/workspace/project',
		projectBasePath: '/workspace',
		browseStartPath: '/workspace',
		showBrowser: false,
		validationStatus: 'valid',
		validationError: null,
		gitRepoStatus: 'git',
		isUpdatingPinnedPath: false,
		isPinnedPath: false,
		nonblankPath: '/workspace/project',
		pinnedProjectPaths: [],
		chatTags: [],
		showTagInput: false,
		permissionMode: 'default',
		thinkingMode: 'none',
		permissionModes: ['default', 'acceptEdits', 'manualBypass', 'bypassPermissions'],
		thinkingModes: ['none', 'low', 'medium', 'high', 'xhigh', 'max'],
		agentSettingDescriptors: [],
		agentSettings: { ownerId: 'claude', schemaVersion: 1, values: {} },
		handlePathFocus: vi.fn(),
		clearError: vi.fn(),
		resetTabCompletions: vi.fn(),
		handleTabCompletion: vi.fn(),
		togglePinnedPath: vi.fn(),
		toggleTagInput: vi.fn(),
		addTag: vi.fn(() => true),
		removeTag: vi.fn(),
		worktreePicker: { isOpen: false, open: vi.fn() } satisfies Pick<WorktreePickerSession, 'isOpen' | 'open'>,
		setPermissionMode: vi.fn(),
		setThinkingMode: vi.fn(),
		setAgentSetting: vi.fn(),
		selectAgent: vi.fn(),
		selectModel: vi.fn(),
		preambles: {
			choice: { mode: 'defaults' },
			preview: { catalogRevision: 0, eligiblePreambles: [], unavailable: [] },
			previewLoading: false,
			configurable: true,
			canLoadAutomaticPreview: true,
			canonicalProjectPath: '/workspace/project',
			catalogChanged: vi.fn(),
			refreshPreview: vi.fn(),
			setExplicit: vi.fn(),
			resetToDefaults: vi.fn(),
			loadAutomaticPreview: vi.fn(),
		},
	} as unknown as NewChatFormState;
}

function renderComposer(
	overrides: {
		modelCatalog?: ModelCatalogStore;
		startup?: NewChatFormState;
		conversationInput?: boolean;
		executorId?: string;
		prompt?: string;
		promptError?: string | null;
		modelSelectionError?: string | null;
		selectableAgentIds?: readonly SessionAgentId[];
		isMobile?: boolean;
		onAppShell?: (appShell: AppShellStore) => void;
	} = {},
) {
	const onPromptChange = vi.fn();
	const onPromptKeydown = vi.fn();
	const startup = overrides.startup ?? makeStartup(overrides.modelSelectionError, overrides.executorId);
	const modelCatalog = overrides.modelCatalog ?? new ModelCatalogStore();
	const remoteSettings = {
		snapshot: { recentAgentSettings: [] },
	} as unknown as RemoteSettingsStore;

	const result = render(ScheduledNewChatComposerTestHost, {
		conversationInput: overrides.conversationInput,
		startup,
		modelCatalog,
		remoteSettings,
		selectableAgentIds: overrides.selectableAgentIds ?? ['claude', 'codex'],
		prompt: overrides.prompt ?? '',
		promptError: overrides.promptError ?? null,
		knownTags: ['qa', 'review-needed'],
		isMobile: overrides.isMobile ?? false,
		onPromptChange,
		onPromptKeydown,
		onAppShell: overrides.onAppShell,
	});

	return { ...result, startup, onPromptChange, onPromptKeydown };
}

describe('ScheduledNewChatComposer', () => {
	it.each([true, false])('gates scheduled catalog retries with validated=%s', async validated => {
		const startup = Object.assign(makeStartup('Model unavailable'), {
			executorReady: true, modelCatalogValidated: validated,
		});
		const modelCatalog = new ModelCatalogStore();
		modelCatalog.error = 'Interrupted';
		modelCatalog.isRefreshing = true;
		const retry = vi.spyOn(modelCatalog, 'forceRefresh').mockResolvedValue();
		renderComposer({ startup, modelCatalog });
		if (validated) {
			expect(screen.queryByRole('button', { name: /Retry/ })).toBeNull();
			return;
		}
		vi.useFakeTimers();
		try {
			const button = screen.getByRole('button', { name: 'Retrying...' });
			await fireEvent.click(button);
			await vi.advanceTimersByTimeAsync(1_999);
			expect(button).toHaveProperty('disabled', true);
			await vi.advanceTimersByTimeAsync(1);
			expect(button).toHaveProperty('disabled', false);
			await fireEvent.click(button);
			expect(retry).toHaveBeenCalledTimes(2);
		} finally {
			vi.useRealTimers();
		}
	});

	it.each(['click', 'online', 'visibilitychange', 'socket'])('recovers failed project validation via %s', async trigger => {
		const times = new SvelteMap([['ws', 1]]);
		const ws = vi.spyOn(context, 'getWs').mockReturnValue({
			get connectionStatus() { return { lastConnectedAt: times.get('ws') ?? null }; },
		} as ReturnType<typeof context.getWs>);
		const retry = vi.fn();
		const startup = Object.assign(makeStartup(), {
			executorReady: true, validationStatus: 'error' as const,
			validationError: 'Scheduled check interrupted', retryPathValidation: retry,
		});
		try {
			const view = renderComposer({ startup });
			expect(screen.getByText('Scheduled check interrupted')).toBeTruthy();
			expect(retry).not.toHaveBeenCalled();
			if (trigger === 'click') await fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
			else if (trigger === 'online') window.dispatchEvent(new Event('online'));
			else if (trigger === 'visibilitychange') document.dispatchEvent(new Event('visibilitychange'));
			else times.set('ws', 2);
			await tick();
			expect(retry).toHaveBeenCalledOnce();
			view.unmount();
			times.set('ws', 3);
			window.dispatchEvent(new Event('online'));
			document.dispatchEvent(new Event('visibilitychange'));
			await tick();
			expect(retry).toHaveBeenCalledOnce();
		} finally {
			ws.mockRestore();
		}
	});

	it('omits preambles but retains template variables for literal input', () => {
		const { container } = renderComposer({ conversationInput: false });
		expect(container.querySelector('[data-slot="scheduled-new-chat-preambles"]')).toBeNull();
		expect(screen.getByRole('button', { name: 'Insert variable' })).toBeTruthy();
	});
	it('uses Files capability for remote Tab completion instead of a Local-only guard', async () => {
		const { startup } = renderComposer({ executorId: '22222222-2222-4222-8222-222222222222' });
		await fireEvent.keyDown(screen.getByLabelText('Project Path'), { key: 'Tab' });
		expect(startup.handleTabCompletion).toHaveBeenCalledOnce();
	});
	it('keeps the prompt and new-chat controls in one composer surface', async () => {
		const { container, startup } = renderComposer();
		const configuration = container.querySelector('[data-slot="scheduled-new-chat-configuration"]');
		const composer = container.querySelector('[data-slot="scheduled-new-chat-composer"]');
		const controls = composer?.querySelector('[data-slot="composer-bottom-bar"]');
		const prompt = screen.getByRole('textbox', { name: 'Prompt' });
		const projectPath = screen.getByRole('textbox', { name: 'Project Path' });
		const selectWorktree = screen.getByRole('button', { name: 'Select a different worktree' });
		const addTags = screen.getByRole('button', { name: 'Add tags' });
		const preambles = container.querySelector('[data-slot="scheduled-new-chat-preambles"]');

		expect(configuration).toBeTruthy();
		expect(container.querySelector('[data-composer-control="script-permission"]')).toBeNull();
		expect(composer).toBeTruthy();
		expect(composer?.className).not.toContain('pb-1.5');
		expect(composer?.contains(prompt)).toBe(true);
		expect(controls).toBeTruthy();
		const modelSelector = screen.getByRole('button', { name: 'Model selector' });
		expect(controls?.contains(modelSelector)).toBe(true);
		expect(modelSelector.dataset.selectableAgentIds).toBe('claude,codex');
		expect(composer?.contains(projectPath)).toBe(false);
		expect(preambles).toBeTruthy();
		expect(
			screen.getByText('Defaults are evaluated when each scheduled chat is created.'),
		).toBeTruthy();
		expect(screen.getByText('No preambles currently apply')).toBeTruthy();

		await fireEvent.click(selectWorktree);
		expect(startup.worktreePicker.open).toHaveBeenCalledOnce();
		await fireEvent.click(addTags);
		expect(startup.toggleTagInput).toHaveBeenCalledOnce();
	});

	it('opens the shared picker and preserves the scheduled editor while managing the catalog', async () => {
		let appShell!: AppShellStore;
		renderComposer({ onAppShell: (value) => (appShell = value) });
		appShell.openScheduledPrompts();

		await fireEvent.click(screen.getByRole('button', { name: 'Edit preambles' }));
		expect(screen.getByRole('dialog', { name: 'Chat preambles' })).toBeTruthy();
		expect(
			screen.getByText(
				'Choose the preambles for chats created by this task. Defaults are evaluated at each run.',
			),
		).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: 'Manage preambles' }));

		expect(appShell.showScheduledPrompts).toBe(true);
		expect(appShell.showPreambles).toBe(true);
	});

	it('forwards prompt input and keyboard events and renders validation feedback', async () => {
		const { onPromptChange, onPromptKeydown } = renderComposer({
			prompt: '/',
			promptError: 'Slash commands are not supported.',
		});
		const prompt = screen.getByRole('textbox', { name: 'Prompt' });

		expect(screen.getByText('Slash commands are not supported.')).toBeTruthy();

		await fireEvent.input(prompt, { target: { value: 'Review the build' } });
		await fireEvent.keyDown(prompt, { key: 'Enter', ctrlKey: true });

		expect(onPromptChange).toHaveBeenCalledWith('Review the build');
		expect(onPromptKeydown).toHaveBeenCalledOnce();
	});

	it('releases input focus before opening the directory browser on mobile', async () => {
		const { startup } = renderComposer({ isMobile: true });
		const projectPath = screen.getByRole('textbox', { name: 'Project Path' });

		projectPath.focus();

		expect(document.activeElement).not.toBe(projectPath);
		expect(startup.handlePathFocus).toHaveBeenCalledOnce();
	});

	it('renders unavailable scheduled model feedback', () => {
		renderComposer({ modelSelectionError: 'Model unavailable' });

		expect(screen.getByText('Model unavailable')).toBeTruthy();
	});
});
