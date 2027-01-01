import { tick } from 'svelte';
import { SvelteMap } from 'svelte/reactivity';
import * as context from '$lib/context';
import { fireEvent, render, screen } from '@testing-library/svelte';
import { describe, expect, it, vi } from 'vitest';
import type { WorktreePickerSession } from '$lib/git/targets/worktree-picker-session.svelte.js';
import type { NewChatFormState } from '$lib/chat/new-chat/new-chat-form-state.svelte.js';
import { ModelCatalogStore } from '$lib/agents/model-catalog-store.svelte';
import type { SessionAgentId } from '$lib/chat/sessions/chat-session-types';
import type { AppShellStore } from '$lib/stores/app-shell.svelte';

vi.mock(
	'$lib/components/model-selector/ComposerModelSelector.svelte',
	async () => import('./ComposerModelSelectorTestStub.svelte'),
);

const ScheduledNewChatComposerTestHost = (await import('./ScheduledNewChatComposerTestHost.svelte'))
	.default;

function makeStartup(
	modelSelectionError: string | null = null,
	executorId = 'local',
): NewChatFormState {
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
		settingsLoaded: true,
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
		worktreePicker: { isOpen: false, open: vi.fn() } satisfies Pick<
			WorktreePickerSession,
			'isOpen' | 'open'
		>,
		setPermissionMode: vi.fn(),
		setThinkingMode: vi.fn(),
		setAgentSetting: vi.fn(),
		selectAgent: vi.fn(),
		selectModel: vi.fn(),
		validateChangedPath: vi.fn(),
		validateAllModelsAgainstLive: vi.fn(),
		reconcileAgentSelection: vi.fn(),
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
		executionPolicy?: 'literal' | 'conversation';
		executorId?: string;
		modelSelectionError?: string | null;
		selectableAgentIds?: readonly SessionAgentId[];
		isMobile?: boolean;
		onAppShell?: (appShell: AppShellStore) => void;
	} = {},
) {
	const startup =
		overrides.startup ?? makeStartup(overrides.modelSelectionError, overrides.executorId);
	const modelCatalog = overrides.modelCatalog ?? new ModelCatalogStore();

	const result = render(ScheduledNewChatComposerTestHost, {
		executionPolicy: overrides.executionPolicy,
		startup,
		modelCatalog,
		selectableAgentIds: overrides.selectableAgentIds ?? ['claude', 'codex'],
		isMobile: overrides.isMobile ?? false,
		onAppShell: overrides.onAppShell,
	});

	return { ...result, startup };
}

describe('ScheduledNewChatComposer', () => {
	it('prevents edits until the initial settings have loaded', () => {
		const startup = Object.assign(makeStartup(), { settingsLoaded: false });
		const { container } = renderComposer({ startup });
		const config = container.querySelector('[data-slot="scheduled-new-chat-configuration"]');
		expect(config?.hasAttribute('inert')).toBe(true);
	});

	it.each([true, false])('gates scheduled catalog retries with validated=%s', async (validated) => {
		const startup = Object.assign(makeStartup('Model unavailable'), {
			executorReady: true,
			modelCatalogValidated: validated,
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

	it.each(['click', 'online', 'visibilitychange', 'socket'])(
		'recovers failed project validation via %s',
		async (trigger) => {
			const times = new SvelteMap([['ws', 1]]);
			const ws = vi.spyOn(context, 'getWs').mockReturnValue({
				get connectionStatus() {
					return { lastConnectedAt: times.get('ws') ?? null };
				},
			} as ReturnType<typeof context.getWs>);
			const retry = vi.fn();
			const startup = Object.assign(makeStartup(), {
				executorReady: true,
				validationStatus: 'error' as const,
				validationError: 'Scheduled check interrupted',
				retryPathValidation: retry,
			});
			try {
				const view = renderComposer({ startup });
				expect(screen.getByText('Scheduled check interrupted')).toBeTruthy();
				expect(retry).not.toHaveBeenCalled();
				if (trigger === 'click')
					await fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
				else if (trigger === 'online') window.dispatchEvent(new Event('online'));
				else if (trigger === 'visibilitychange')
					document.dispatchEvent(new Event('visibilitychange'));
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
		},
	);

	it('omits preambles for literal input', () => {
		const { container } = renderComposer({ executionPolicy: 'literal' });
		expect(container.querySelector('[data-slot="scheduled-new-chat-preambles"]')).toBeNull();
	});
	it('uses Files capability for remote Tab completion instead of a Local-only guard', async () => {
		const { startup } = renderComposer({ executorId: '22222222-2222-4222-8222-222222222222' });
		await fireEvent.keyDown(screen.getByLabelText('Project'), { key: 'Tab' });
		expect(startup.handleTabCompletion).toHaveBeenCalledOnce();
	});
	it('allows pinned paths and Git worktrees without file browsing', () => {
		const startup = Object.assign(makeStartup(), {
			filesAvailable: false,
			pinnedProjectPaths: ['/projects/pinned'],
		});
		renderComposer({ startup });
		expect(screen.getByText('pinned')).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Select a different worktree' })).toBeTruthy();
	});

	it('keeps new-chat controls together in Destination', async () => {
		const { container, startup } = renderComposer();
		const configuration = container.querySelector('[data-slot="scheduled-new-chat-configuration"]');
		const controls = configuration?.querySelector('[data-slot="composer-bottom-bar"]');
		const projectPath = screen.getByRole('textbox', { name: 'Project' });
		const selectWorktree = screen.getByRole('button', { name: 'Select a different worktree' });
		const addTags = screen.getByRole('button', { name: 'Add tags' });
		const preambles = container.querySelector('[data-slot="scheduled-new-chat-preambles"]');

		expect(configuration).toBeTruthy();
		expect(container.querySelector('[data-composer-control="script-permission"]')).toBeNull();
		expect(controls).toBeTruthy();
		const modelSelector = screen.getByRole('button', { name: 'Model selector' });
		expect(controls?.contains(modelSelector)).toBe(true);
		expect(modelSelector.dataset.selectableAgentIds).toBe('claude,codex');
		expect(configuration?.contains(projectPath)).toBe(true);
		expect(preambles).toBeTruthy();
		expect(
			screen.getByTitle('Defaults are evaluated when each scheduled chat is created.'),
		).toBeTruthy();
		expect(screen.getByText('None')).toBeTruthy();

		await fireEvent.click(selectWorktree);
		expect(startup.worktreePicker.open).toHaveBeenCalledOnce();
		await fireEvent.click(addTags);
		expect(startup.toggleTagInput).toHaveBeenCalledOnce();
	});

	it('opens the shared picker and preserves the scheduled editor while managing the catalog', async () => {
		let appShell!: AppShellStore;
		renderComposer({ onAppShell: (value) => (appShell = value) });
		appShell.openScheduledPrompts();

		await fireEvent.click(screen.getByRole('button', { name: 'Change prompts and scripts' }));
		expect(screen.getByRole('dialog', { name: 'Prompts & scripts in this chat' })).toBeTruthy();
		expect(
			screen.getByText(
				'Choose prompts and scripts for chats created by this task. Defaults are evaluated at each run.',
			),
		).toBeTruthy();
		expect(screen.queryByRole('button', { name: 'Manage preambles' })).toBeNull();
		appShell.openPreamblesOverScheduledPrompts();

		expect(appShell.showScheduledPrompts).toBe(true);
		expect(appShell.showPreambles).toBe(true);
	});

	it('releases input focus before opening the directory browser on mobile', async () => {
		const { startup } = renderComposer({ isMobile: true });
		const projectPath = screen.getByRole('textbox', { name: 'Project' });

		projectPath.focus();

		expect(document.activeElement).not.toBe(projectPath);
		expect(startup.handlePathFocus).toHaveBeenCalledOnce();
	});

	it('renders unavailable scheduled model feedback', () => {
		renderComposer({ modelSelectionError: 'Model unavailable' });

		expect(screen.getByText('Model unavailable')).toBeTruthy();
	});
});
