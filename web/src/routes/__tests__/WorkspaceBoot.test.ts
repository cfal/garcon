import { cleanup, render } from '@testing-library/svelte';
import { flushSync } from 'svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { AuthStore } from '$lib/stores/auth.svelte.js';
import type { LocalSettingsStore } from '$lib/stores/local-settings.svelte.js';
import { SYNTHETIC_DIGEST, validateResponse } from '$lib/workflows/__tests__/workflow-fixtures.js';
import type { workflowWorkspaceHarness } from '$lib/workflows/__tests__/workflow-workspace-harness.js';
import type { WorkflowDefinition, WorkflowPublishRequest } from '$shared/workflow-types';
import WorkspaceBoot from '../WorkspaceBoot.svelte';

type WorkflowHarness = ReturnType<typeof workflowWorkspaceHarness>;
type BootLocalSettings = Pick<
	LocalSettingsStore,
	| 'imageCacheSizeMiB'
	| 'sidebarSearchResultSort'
	| 'browserNotifications'
	| 'completionSoundMode'
	| 'hadSavedSettingsOnLoad'
>;

const boot = vi.hoisted(() => ({
	auth: null as unknown as AuthStore,
	localSettings: null as unknown as BootLocalSettings,
	harness: null as unknown as WorkflowHarness,
	fileImagesSetOwner: vi.fn(),
	modelCatalogSetOwner: vi.fn(),
	chatSessionsSetOwner: vi.fn(),
	chatSessionsQuietRefresh: vi.fn(async () => undefined),
	setFileImages: vi.fn(),
}));

vi.mock('$lib/events/workspace-router.js', () => ({
	subscribeWorkspaceEvents: vi.fn(() => () => undefined),
}));
vi.mock('$lib/events/browser-notifications-router.js', () => ({
	BrowserNotificationsRouter: class {
		start() {}
		destroy() {}
		releasePermissions() {}
	},
}));
vi.mock('$lib/notifications/browser-notifications.js', () => ({
	BrowserNotificationService: class {
		start() {}
		destroy() {}
	},
}));
vi.mock('$lib/chat/actions/chat-navigation.js', () => ({
	gotoChat: vi.fn(async () => undefined),
}));
vi.mock('$lib/components/layout/NativeReadySignal.svelte', async () => ({
	default: (await import('$lib/components/layout/__tests__/AppShellGenericStub.svelte')).default,
}));
vi.mock('$lib/native/connection-notification.js', () => ({
	installNativeConnectionNotification: vi.fn(() => () => undefined),
}));
vi.mock('$lib/components/auth/ReauthenticationOverlay.svelte', async () => ({
	default: (await import('$lib/components/layout/__tests__/AppShellGenericStub.svelte')).default,
}));
vi.mock('$lib/files/images/file-image-cache.svelte.js', () => ({
	FileImageCache: class {
		setOwner = boot.fileImagesSetOwner;
		setIdleBudget = vi.fn();
		destroy = vi.fn();
	},
}));
vi.mock('$lib/context/file-images-context.js', () => ({
	setFileImages: boot.setFileImages,
}));
vi.mock('$lib/stores/remote-settings.svelte.js', () => ({
	createRemoteSettingsStore: () => ({
		snapshot: null,
		refreshLatest: vi.fn(async () => undefined),
		ensureLoadedInBackground: vi.fn(async () => undefined),
	}),
}));
vi.mock('$lib/scheduling/scheduled-prompts-store.svelte.js', () => ({
	createScheduledPromptsStore: () => ({ refreshIfLoaded: vi.fn(async () => undefined) }),
}));
vi.mock('$lib/preambles/preambles-store.svelte.js', () => ({
	createPreamblesStore: () => ({ refreshIfLoaded: vi.fn(async () => undefined) }),
}));
vi.mock('$lib/executors/executors-store.svelte.js', () => ({
	ExecutorsStore: class {
		executors: [] = [];
		hasSnapshot = false;
		refresh = vi.fn(async () => undefined);
	},
}));
vi.mock('$lib/executors/executor-inventory-changes.js', () => ({
	ExecutorInventoryChanges: class {
		observe = vi.fn(() => false);
	},
}));
vi.mock('$lib/api-providers/api-providers-store.svelte.js', () => ({
	ApiProvidersStore: class {
		invalidateAll = vi.fn();
		invalidate = vi.fn();
	},
}));
vi.mock('$lib/preambles/chat-selection-invalidation-hub.js', () => ({
	createChatPreambleSelectionInvalidationHub: () => ({ publishReconnect: vi.fn() }),
}));
vi.mock('$lib/snippets/snippets-store.svelte.js', () => ({
	createSnippetsStore: () => ({ refreshIfLoaded: vi.fn(async () => undefined) }),
}));
vi.mock('$lib/stores/minute-clock.svelte.js', () => ({
	createMinuteClockStore: () => ({ destroy: vi.fn() }),
}));
vi.mock('$lib/stores/navigation.js', () => ({
	createNavigationStore: () => ({}),
}));
vi.mock('$lib/chat/sessions/chat-sessions.svelte.js', () => ({
	createChatSessionsStore: () => ({
		orderedChats: [],
		selectedChatId: null,
		byId: {},
		isChatProcessing: vi.fn(() => false),
		setOwner: boot.chatSessionsSetOwner,
		setConnected: vi.fn(),
		quietRefreshChats: boot.chatSessionsQuietRefresh,
	}),
}));
vi.mock('$lib/stores/app-shell.svelte.js', () => ({
	createAppShellStore: () => ({
		projectBasePath: '/',
		openOnboardingWizard: vi.fn(),
	}),
}));
vi.mock('$lib/ws/connection.svelte.js', () => ({
	createWsConnection: () => ({
		pause: vi.fn(),
		connect: vi.fn(),
		disconnect: vi.fn(),
		onConnectionChange: vi.fn(() => () => undefined),
		onAuthFailure: null,
		isConnected: false,
		connectionStatus: 'idle',
	}),
}));
vi.mock('$lib/ws/reconnect-effect.svelte.js', () => ({
	createWsReconnectEffect: vi.fn(),
}));
vi.mock('$lib/ws/chat-processing-reconciler.svelte.js', () => ({
	ChatProcessingReconciler: class {
		destroy = vi.fn();
	},
}));
vi.mock('$lib/chat/sessions/read-receipt-outbox.svelte.js', () => ({
	createReadReceiptOutbox: () => ({ destroy: vi.fn() }),
}));
vi.mock('$lib/agents/model-catalog-store.svelte.js', () => ({
	createModelCatalogStore: () => ({
		setOwner: boot.modelCatalogSetOwner,
		reconcileExecutors: vi.fn(),
		invalidateAll: vi.fn(),
		refreshIfStale: vi.fn(async () => undefined),
		dispose: vi.fn(),
	}),
}));
vi.mock('$lib/stores/notifications.svelte.js', () => ({
	createNotificationsStore: () => ({ error: vi.fn(), info: vi.fn() }),
}));
vi.mock('$lib/notifications/completion-sound.js', () => ({
	installCompletionSoundUnlockListeners: vi.fn(() => () => undefined),
}));
vi.mock('$lib/sidebar/search/sidebar-search-store.svelte.js', () => ({
	createSidebarSearchStore: () => ({
		applyTranscriptSearchStatus: vi.fn(),
		loadSavedSearches: vi.fn(async () => undefined),
		destroy: vi.fn(),
	}),
}));
vi.mock('$lib/git/pull-requests/gh-capability.svelte.js', () => ({
	createGhCapabilityStore: () => ({ destroy: vi.fn() }),
}));
vi.mock('$lib/sidebar/projects/sidebar-project-collapse.svelte.js', () => ({
	createSidebarProjectCollapseStore: () => ({
		forgetDeletedChat: vi.fn(),
		destroy: vi.fn(),
	}),
}));
vi.mock('$lib/onboarding/startup-onboarding.js', () => ({
	StartupOnboardingState: class {
		resolve = vi.fn(() => null);
	},
}));
vi.mock('$lib/context', () => ({
	getAuth: () => boot.auth,
	getLocalSettings: () => boot.localSettings,
	setNavigation: vi.fn(),
	setChatSessions: vi.fn(),
	setAppShell: vi.fn(),
	setWs: vi.fn(),
	setChatProcessingReconciler: vi.fn(),
	setFileSessions: vi.fn(),
	setWorkflowWorkspace: vi.fn(),
	setReadReceiptOutbox: vi.fn(),
	setModelCatalog: vi.fn(),
	setRemoteSettings: vi.fn(),
	setNotifications: vi.fn(),
	setSidebarSearch: vi.fn(),
	setSidebarProjectCollapse: vi.fn(),
	setMinuteClock: vi.fn(),
	setGhCapability: vi.fn(),
	setScheduledPrompts: vi.fn(),
	setPreambles: vi.fn(),
	setExecutors: vi.fn(),
	setApiProviders: vi.fn(),
	setChatPreambleSelectionInvalidationHub: vi.fn(),
	setSnippets: vi.fn(),
	setWorkspaceLayout: vi.fn(),
	setWorkspaceContext: vi.fn(),
	setProjectResolution: vi.fn(),
	setTerminalRegistry: vi.fn(),
	setBrowserTabs: vi.fn(),
	setWorkspaceCoordinator: vi.fn(),
	setWorkspaceWindowDnd: vi.fn(),
	setWorkspaceHostGeometry: vi.fn(),
	setTransientLayers: vi.fn(),
	setSurfaceFrames: vi.fn(),
	setWorkspaceShortcuts: vi.fn(),
	setWorkbenchCommands: vi.fn(),
	setGitQuickSummary: vi.fn(),
	setGitBranchActions: vi.fn(),
	setGitMutations: vi.fn(),
	setGitReviewDisplay: vi.fn(),
	setGitViewLauncher: vi.fn(),
	setSingletonSurfaces: vi.fn(),
}));
vi.mock('$lib/events/transcript-search-status-controller.js', () => ({
	TranscriptSearchStatusController: class {
		refresh = vi.fn(async () => undefined);
		cancelRefresh = vi.fn();
		start = vi.fn();
		destroy = vi.fn();
	},
}));
vi.mock('$lib/components/layout/AppShell.svelte', async () => ({
	default: (await import('$lib/components/layout/__tests__/AppShellGenericStub.svelte')).default,
}));
vi.mock('$lib/components/shared/CommandMenu.svelte', async () => ({
	default: (await import('$lib/components/layout/__tests__/AppShellGenericStub.svelte')).default,
}));
vi.mock('$lib/components/shared/KeyboardShortcuts.svelte', async () => ({
	default: (await import('$lib/components/layout/__tests__/AppShellGenericStub.svelte')).default,
}));
vi.mock('$lib/api/chats', () => ({
	searchChatTranscripts: vi.fn(async () => ({ results: [], nextCursor: null })),
}));
vi.mock('$lib/workspace/terminal-client-identity.svelte.js', () => ({
	TerminalClientIdentity: class {
		established = false;
		clientId = null;
		ready = Promise.resolve(null);
		destroy = vi.fn();
	},
}));
vi.mock('$lib/workspace/terminal-launcher-dismissal.js', () => ({
	isTerminalLauncherDismissed: vi.fn(() => false),
	serializeTerminalLauncherDismissal: vi.fn(() => ''),
}));
vi.mock('$lib/workspace/workspace-services.js', async () => {
	const { workflowWorkspaceHarness } =
		await import('$lib/workflows/__tests__/workflow-workspace-harness.js');
	return {
		createWorkspaceServices: vi.fn(() => {
			const harness = workflowWorkspaceHarness();
			boot.harness = harness;
			return {
				layout: {},
				context: {},
				projectResolution: {},
				terminals: {
					setThemePresentation: vi.fn(),
					authChanged: vi.fn(),
					initialize: vi.fn(async () => undefined),
				},
				transientLayers: {},
				surfaceFrames: {},
				gitQuickSummary: {},
				gitMutations: {},
				gitBranchActions: {},
				gitReviewDisplay: {},
				gitViews: {},
				singletonSurfaces: {},
				files: {
					setThemePresentation: vi.fn(),
					initializeRecovery: vi.fn(async () => undefined),
				},
				workflows: harness.workspace,
				coordinator: {},
				browserTabs: { initialize: vi.fn(async () => undefined) },
				windowDnd: {},
				hostGeometry: {},
				shortcuts: {},
				commands: {},
				destroy: () => harness.workspace.destroy(),
			};
		}),
	};
});
vi.mock('$lib/chat-board/catalog/chat-board-invalidation-hub.js', () => ({
	createChatBoardInvalidationHub: () => ({ publishReconnect: vi.fn() }),
}));
vi.mock('$lib/tickets/catalog/tickets-invalidation-hub.js', () => ({
	TicketsInvalidationHub: class {
		publishAuthority = vi.fn();
		publishAvailability = vi.fn();
		publishReconnect = vi.fn();
	},
}));
vi.mock('$lib/context/tickets-context.js', () => ({
	setTicketChat: vi.fn(),
	setTicketsInvalidations: vi.fn(),
}));
vi.mock('$lib/tickets/chat/ticket-chat-controller.svelte.js', () => ({
	TicketChatController: class {},
}));

const AUTH_KEY = JSON.stringify(['authenticated', 'user-a']);
const localSettings: BootLocalSettings = {
	imageCacheSizeMiB: 64,
	sidebarSearchResultSort: 'relevance',
	browserNotifications: false,
	completionSoundMode: 'off',
	hadSavedSettingsOnLoad: false,
};

function authenticatedStore(): AuthStore {
	const auth = new AuthStore();
	auth.authDisabled = false;
	auth.token = 'synthetic-token';
	auth.user = { id: 'user-a', username: 'user-a' };
	auth.presentationOwner = { mode: 'authenticated', key: 'user-a' };
	auth.availability = 'active';
	auth.logoutPending = false;
	return auth;
}

function mountWorkspaceBoot(): void {
	render(WorkspaceBoot, {
		visible: false,
		terminalPresentation: null,
		editorPresentation: null,
	});
	flushSync();
}

function manualPublisher() {
	const requests: WorkflowPublishRequest[] = [];
	const committed = new Map<string, WorkflowDefinition>();
	const pending: { request: WorkflowPublishRequest; resolve: () => void }[] = [];
	const publish = vi.fn((request: WorkflowPublishRequest) => {
		requests.push(request);
		const definition = committed.get(request.requestId) ?? {
			definitionId: request.definitionId,
			revision: (request.expectedRevision ?? 0) + 1,
			name: request.name,
			bundleDigest: SYNTHETIC_DIGEST,
		};
		committed.set(request.requestId, definition);
		return new Promise<WorkflowDefinition>((resolve) => {
			pending.push({ request, resolve: () => resolve(definition) });
		});
	});
	return { publish, requests, committed, pending };
}

async function prepareBootDraft(publisher: ReturnType<typeof manualPublisher>['publish']) {
	const { workspace, deps, drafts, receipts } = boot.harness;
	deps.validate = async (request) => validateResponse({ draftRevision: request.draftRevision });
	deps.publishDefinition = publisher;
	deps.validationDelayMs = 0;
	deps.persistDelayMs = 0;
	const draft = workspace.createDraft();
	await vi.waitFor(() => expect(draft.canSave).toBe(true));
	return { workspace, deps, drafts, receipts, draft };
}

describe('WorkspaceBoot workflow owner wiring', () => {
	beforeEach(() => {
		boot.auth = authenticatedStore();
		boot.localSettings = localSettings;
		boot.fileImagesSetOwner.mockClear();
		boot.modelCatalogSetOwner.mockClear();
		boot.chatSessionsSetOwner.mockClear();
		boot.chatSessionsQuietRefresh.mockClear();
		boot.setFileImages.mockClear();
	});

	afterEach(() => {
		cleanup();
	});

	it.each(['storage-unavailable', 'reauth-required'] as const)(
		'fences workflow authority during %s and restores same-owner drafts on recovery',
		(availability) => {
			mountWorkspaceBoot();
			const { workspace, drafts } = boot.harness;
			expect(workspace.ownerReady).toBe(true);
			const initialEpoch = workspace.ownerEpoch;
			expect(boot.chatSessionsSetOwner).toHaveBeenLastCalledWith(AUTH_KEY, {
				active: true,
				verifiedLogout: false,
			});
			expect(boot.chatSessionsQuietRefresh).not.toHaveBeenCalled();
			const draft = workspace.createDraft();
			expect(drafts.has(draft.id)).toBe(true);

			boot.auth.availability = availability;
			flushSync();
			expect(boot.auth.isAuthenticated).toBe(false);
			expect(boot.auth.presentationOwner).toEqual({ mode: 'authenticated', key: 'user-a' });
			expect(workspace.ownerReady).toBe(false);
			expect(boot.chatSessionsSetOwner).toHaveBeenLastCalledWith(AUTH_KEY, {
				active: false,
				verifiedLogout: false,
			});
			expect(workspace.ownerEpoch).toBe(initialEpoch + 1);
			expect(workspace.draft(draft.id)).toBe(draft);
			expect(drafts.has(draft.id)).toBe(true);
			expect(() => workspace.createDraft()).toThrow();
			expect(boot.fileImagesSetOwner).toHaveBeenLastCalledWith(AUTH_KEY);
			expect(boot.modelCatalogSetOwner).toHaveBeenLastCalledWith(AUTH_KEY);

			boot.auth.availability = 'active';
			flushSync();
			expect(boot.auth.isAuthenticated).toBe(true);
			expect(workspace.ownerReady).toBe(true);
			expect(boot.chatSessionsSetOwner).toHaveBeenLastCalledWith(AUTH_KEY, {
				active: true,
				verifiedLogout: false,
			});
			expect(workspace.ownerEpoch).toBe(initialEpoch + 2);
			expect(workspace.draft(draft.id)).toBe(draft);
			expect(drafts.has(draft.id)).toBe(true);
			expect(workspace.createDraft()).toBeDefined();
		},
	);

	it('purges workflow authority on verified logout', () => {
		mountWorkspaceBoot();
		const { workspace, drafts } = boot.harness;
		const draft = workspace.createDraft();
		expect(drafts.has(draft.id)).toBe(true);

		boot.auth.presentationOwner = null;
		boot.auth.logoutPending = true;
		boot.auth.availability = 'logging-out';
		boot.auth.token = null;
		boot.auth.user = null;
		flushSync();

		expect(workspace.ownerReady).toBe(false);
		expect(boot.chatSessionsSetOwner).toHaveBeenLastCalledWith(null, {
			active: false,
			verifiedLogout: true,
		});
		expect(workspace.draft(draft.id)).toBeNull();
		expect(drafts.size).toBe(0);
	});

	it('reconciles a fenced first save through explicit retry after same-owner recovery', async () => {
		mountWorkspaceBoot();
		const server = manualPublisher();
		const { workspace, receipts, draft } = await prepareBootDraft(server.publish);
		const saving = draft.saveDefinition('Synthetic review', true);
		expect(server.requests).toHaveLength(1);
		const original = server.requests[0];
		expect(receipts.size).toBe(1);

		boot.auth.availability = 'storage-unavailable';
		flushSync();
		expect(workspace.ownerReady).toBe(false);
		server.pending[0].resolve();
		const result = await saving;
		expect(result).toMatchObject({
			ok: true,
			current: false,
			definition: { definitionId: original.definitionId, revision: 1 },
		});
		expect(draft.published).toBeNull();
		expect(draft.publishReceipt.pending).toMatchObject({
			requestId: original.requestId,
			intent: {
				definitionId: original.definitionId,
				expectedRevision: null,
				name: 'Synthetic review',
				bundleDigest: SYNTHETIC_DIGEST,
			},
		});
		expect(receipts.size).toBe(1);
		expect(server.publish).toHaveBeenCalledTimes(1);

		boot.auth.availability = 'active';
		flushSync();
		expect(workspace.ownerReady).toBe(true);
		expect(server.publish).toHaveBeenCalledTimes(1);
		expect(draft.publishRecovery('Synthetic review', true)).toBe('retry');
		const retrying = draft.saveDefinition('Synthetic review', true);
		expect(server.publish).toHaveBeenCalledTimes(2);
		expect(server.requests[1]).toEqual(original);
		expect(server.requests[1].definitionId).toBe(original.definitionId);
		server.pending[1].resolve();
		const retried = await retrying;
		expect(retried).toMatchObject({
			ok: true,
			current: true,
			definition: { definitionId: original.definitionId, revision: 1 },
		});
		expect(draft.published).toEqual({
			definitionId: original.definitionId,
			revision: 1,
			bundleDigest: SYNTHETIC_DIGEST,
		});
		expect(draft.publishReceipt.pending).toBeNull();
		expect(server.committed.size).toBe(1);
		expect(receipts.size).toBe(0);
	});

	it.each(['verified-logout', 'owner-switch'] as const)(
		'purges a retained fenced save receipt on %s',
		async (transition) => {
			mountWorkspaceBoot();
			const server = manualPublisher();
			const { workspace, drafts, receipts, draft } = await prepareBootDraft(server.publish);
			const saving = draft.saveDefinition('Synthetic review', true);
			boot.auth.availability = 'storage-unavailable';
			flushSync();
			server.pending[0].resolve();
			await saving;
			expect(receipts.size).toBe(1);

			if (transition === 'verified-logout') {
				boot.auth.presentationOwner = null;
				boot.auth.logoutPending = true;
				boot.auth.availability = 'logging-out';
				boot.auth.token = null;
				boot.auth.user = null;
			} else {
				boot.auth.presentationOwner = { mode: 'authenticated', key: 'user-b' };
				boot.auth.user = { id: 'user-b', username: 'user-b' };
				boot.auth.token = 'synthetic-token-b';
				boot.auth.availability = 'active';
			}
			flushSync();

			expect(receipts.size).toBe(0);
			expect(drafts.size).toBe(0);
			expect(workspace.draft(draft.id)).toBeNull();
		},
	);
});
