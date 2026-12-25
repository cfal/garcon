import { cleanup, render } from '@testing-library/svelte';
import { flushSync } from 'svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { AuthStore } from '$lib/stores/auth.svelte.js';
import { LocalSettingsStore } from '$lib/stores/local-settings.svelte.js';
import { SYNTHETIC_DIGEST, validateResponse } from '$lib/workflows/__tests__/workflow-fixtures.js';
import { workflowWorkspaceHarness } from '$lib/workflows/__tests__/workflow-workspace-harness.js';
import type { WorkflowDefinition, WorkflowPublishRequest } from '$shared/workflow-types';
import { BrowserNotificationsRouter } from '$lib/events/browser-notifications-router.js';
import { BrowserNotificationCoordinator } from '$lib/notifications/browser-notification-coordinator.js';
import type { CompletionSoundPreferences } from '$lib/notifications/completion-sound.js';
import { browserWorkspace, type WorkspaceEnvironment } from '$lib/app/workspace-runtime.js';
import { WsConnection } from '$lib/ws/connection.svelte.js';
import { ModelCatalogStore } from '$lib/agents/model-catalog-store.svelte.js';
import { ChatSessionsStore } from '$lib/chat/sessions/chat-sessions.svelte.js';
import { FileImageCache } from '$lib/files/images/file-image-cache.svelte.js';
import WorkspaceRuntimeHarness from './WorkspaceRuntimeHarness.svelte';

type NotificationRouterOptions = ConstructorParameters<typeof BrowserNotificationsRouter>[2];
type CoordinatorOptions = ConstructorParameters<typeof BrowserNotificationCoordinator>[1];
type CoordinatorRecord = Pick<BrowserNotificationCoordinator, 'run' | 'destroy'> & {
	channel: string;
	options: CoordinatorOptions;
};

function createBoot() {
	const auth = authenticatedStore();
	const localSettings = new LocalSettingsStore();
	let harness: ReturnType<typeof workflowWorkspaceHarness>;
	const coordinators: CoordinatorRecord[] = [];
	let routerOptions: NotificationRouterOptions | null = null;
	function createSocket() {
		const ws = new WsConnection();
		ws.isConnected = true;
		vi.spyOn(ws, 'connect').mockImplementation(() => {});
		vi.spyOn(ws, 'pause').mockImplementation(() => {});
		return ws;
	}
	let ws: WsConnection;
	const removeUnlock = vi.fn();
	const env = {
		...browserWorkspace(),
		installCompletionSoundUnlockListeners: vi.fn(() => removeUnlock),
		createWsConnection: () => (ws = createSocket()),
		createWorkflowWorkspace: () => {
			harness = workflowWorkspaceHarness();
			return harness.workspace;
		},
		getSessionStorageItem: () => null,
		setSessionStorageItem: vi.fn(),
		getRouteIdentity: () => '/',
		gotoChat: vi.fn(async () => {}),
		createRouter: (connection, delivery, options) => {
			routerOptions = options;
			return new BrowserNotificationsRouter(connection, delivery, options);
		},
		createCoordinator: (channel, options) => {
			const coordinator = new BrowserNotificationCoordinator(channel, options);
			coordinator.run = vi.fn(coordinator.run.bind(coordinator));
			coordinators.push({
				channel,
				options,
				run: coordinator.run,
				destroy: vi.spyOn(coordinator, 'destroy'),
			});
			return coordinator;
		},
		playCompletionSound: vi.fn(async (_preferences: CompletionSoundPreferences) => undefined),
		isCompletionSoundRunning: vi.fn(() => true),
		unlockCompletionSound: vi.fn(async () => true),
	} satisfies WorkspaceEnvironment;
	return {
		auth, localSettings, coordinators, env, removeUnlock,
		get ws() { return ws; },
		get harness() { return harness; },
		get routerOptions() { return routerOptions; },
		fileImagesSetOwner: vi.spyOn(FileImageCache.prototype, 'setOwner'),
		modelCatalogSetOwner: vi.spyOn(ModelCatalogStore.prototype, 'setOwner'),
		chatSessionsSetOwner: vi.spyOn(ChatSessionsStore.prototype, 'setOwner'),
		chatSessionsQuietRefresh: vi.spyOn(ChatSessionsStore.prototype, 'quietRefreshChats'),
	};
}

let boot: ReturnType<typeof createBoot>;

beforeEach(() => {
	vi.stubGlobal('fetch', vi.fn(() => new Promise<Response>(() => {})));
	boot = createBoot();
});

afterEach(() => {
	cleanup();
	boot.localSettings.destroy();
	vi.restoreAllMocks();
	vi.unstubAllGlobals();
});

const AUTH_KEY = JSON.stringify(['authenticated', 'user-a']);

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

function mountWorkspaceBoot(visible = false) {
	const view = render(WorkspaceRuntimeHarness, {
		auth: boot.auth,
		localSettings: boot.localSettings,
		env: boot.env,
		visible,
	});
	flushSync();
	return view;
}

function notificationRouterOptions(): NotificationRouterOptions {
	const options = boot.routerOptions;
	if (!options) throw new Error('Expected browser notification router wiring');
	return options;
}

function completionCoordinator(): CoordinatorRecord {
	const coordinator = boot.coordinators.find(
		(candidate) => candidate.channel === 'garcon-completion-sound',
	);
	if (!coordinator) throw new Error('Expected completion sound coordinator wiring');
	return coordinator;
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

describe('WorkspaceBoot completion sound wiring', () => {
	beforeEach(() => {
		boot.localSettings.browserNotifications = false;
		boot.localSettings.completionSoundMode = 'default';
		boot.localSettings.completionSoundVolume = 0.45;
		boot.localSettings.completionSoundVisibility = 'always';
	});

	it('plays through a dedicated coordinator with notifications off and destroys it with the workspace', async () => {
		vi.spyOn(document, 'visibilityState', 'get').mockReturnValue('visible');
		vi.spyOn(document, 'hasFocus').mockReturnValue(true);
		const view = mountWorkspaceBoot(true);
		const coordinator = completionCoordinator();
		const router = notificationRouterOptions();
		expect(router.enabled()).toBe(false);
		expect(coordinator.options.eligible()).toBe(true);
		expect(coordinator.options.isFocused()).toBe(false);

		router.onTurnFinished('completion:background:turn');

		await vi.waitFor(() =>
			expect(boot.env.playCompletionSound).toHaveBeenCalledExactlyOnceWith(
				{
					mode: 'default',
					volume: 0.45,
					visibility: 'always',
				},
				{ signal: expect.any(AbortSignal) },
			),
		);
		expect(coordinator.run).toHaveBeenCalledExactlyOnceWith(
			'completion:background:turn',
			expect.any(Function),
		);
		view.unmount();
		expect(coordinator.destroy).toHaveBeenCalledOnce();
	});

	it('keeps notifications enabled while sound off suppresses playback', async () => {
		boot.localSettings.browserNotifications = true;
		boot.localSettings.completionSoundMode = 'off';
		mountWorkspaceBoot(true);
		const coordinator = completionCoordinator();
		const router = notificationRouterOptions();
		expect(router.enabled()).toBe(true);
		expect(coordinator.options.eligible()).toBe(false);

		router.onTurnFinished('completion:background:turn');

		expect(boot.env.unlockCompletionSound).not.toHaveBeenCalled();
		expect(boot.env.playCompletionSound).not.toHaveBeenCalled();
	});

	it('silences a focused tab only when sound is limited to an unfocused app', async () => {
		boot.localSettings.completionSoundVisibility = 'unfocused';
		vi.spyOn(document, 'visibilityState', 'get').mockReturnValue('visible');
		vi.spyOn(document, 'hasFocus').mockReturnValue(true);
		mountWorkspaceBoot(true);
		const coordinator = completionCoordinator();
		expect(coordinator.options.isFocused()).toBe(true);

		notificationRouterOptions().onTurnFinished('completion:background:turn');

		await vi.waitFor(() => expect(coordinator.run).toHaveBeenCalledOnce());
		expect(boot.env.playCompletionSound).not.toHaveBeenCalled();
	});

	it('requires a visible connected workspace, positive volume, before starting audio', () => {
		const view = mountWorkspaceBoot(true);
		expect(completionCoordinator().options.eligible()).toBe(true);

		boot.ws.isConnected = false;
		expect(completionCoordinator().options.eligible()).toBe(false);
		boot.ws.isConnected = true;
		boot.localSettings.completionSoundVolume = 0;
		expect(completionCoordinator().options.eligible()).toBe(false);
		boot.localSettings.completionSoundVolume = 0.45;

		view.unmount();
		boot.coordinators.length = 0;
		mountWorkspaceBoot(false);
		expect(completionCoordinator().options.eligible()).toBe(false);
	});

	it('skips a refused turn and tries again on the next turn', async () => {
		mountWorkspaceBoot(true);
		boot.env.unlockCompletionSound.mockResolvedValueOnce(false);
		const router = notificationRouterOptions();
		router.onTurnFinished('refused');
		router.onTurnFinished('allowed');
		await vi.waitFor(() => expect(boot.env.playCompletionSound).toHaveBeenCalledOnce());
		expect(completionCoordinator().run).toHaveBeenCalledExactlyOnceWith(
			'allowed',
			expect.any(Function),
		);
	});

	it('ignores late readiness after teardown', async () => {
		const view = mountWorkspaceBoot(true);
		notificationRouterOptions().onTurnFinished('late');
		view.unmount();
		await Promise.resolve();
		expect(completionCoordinator().run).not.toHaveBeenCalled();
		expect(boot.env.playCompletionSound).not.toHaveBeenCalled();
	});

	it('lets another tab play when audio suspends during the first probe', async () => {
		mountWorkspaceBoot(true);
		const first = completionCoordinator();
		mountWorkspaceBoot(true);
		const second = boot.coordinators[1];
		const play = vi.fn();
		const probing = first.run('turn', () => play('first'));
		boot.env.isCompletionSoundRunning.mockReturnValue(false);
		await probing;
		boot.env.isCompletionSoundRunning.mockReturnValue(true);
		await second.run('turn', () => play('second'));
		expect(play).toHaveBeenCalledExactlyOnceWith('second');
	});

	it('keeps a stalled tab out of the lock for four consecutive turns', async () => {
		let tail = Promise.resolve();
		const request = vi.fn((_name: string, attempt: () => Promise<boolean | undefined>) => {
			const result = tail.then(attempt);
			tail = result.then(() => undefined);
			return result;
		});
		vi.stubGlobal('navigator', { locks: { request } });
		mountWorkspaceBoot(true);
		const stalled = notificationRouterOptions();
		boot.env.playCompletionSound.mockReturnValueOnce(new Promise<undefined>(() => {}));
		mountWorkspaceBoot(true);
		const ready = notificationRouterOptions();
		for (let turn = 0; turn < 4; turn++) {
			boot.env.unlockCompletionSound.mockReturnValueOnce(new Promise<boolean>(() => {}));
			stalled.onTurnFinished(String(turn));
			ready.onTurnFinished(String(turn));
		}
		await vi.waitFor(() => expect(boot.env.playCompletionSound).toHaveBeenCalledTimes(4));
		expect(request).toHaveBeenCalledTimes(4);
	});
});

it('connects with the new token when an authenticated session rotates credentials', () => {
	mountWorkspaceBoot(true);
	expect(boot.ws.connect).toHaveBeenCalledExactlyOnceWith('synthetic-token', false);
	boot.auth.token = 'replacement-token';
	flushSync();
	expect(boot.ws.connect).toHaveBeenCalledTimes(2);
	expect(boot.ws.connect).toHaveBeenLastCalledWith('replacement-token', false);
});

it('owns the authentication failure handler and sound unlock listeners only while mounted', async () => {
	const reconcile = vi.spyOn(boot.auth, 'reconcile').mockResolvedValue();
	const view = mountWorkspaceBoot(true);
	const retry = vi.spyOn(boot.ws, 'retryAfterAuthProbe');
	expect(boot.env.installCompletionSoundUnlockListeners).toHaveBeenCalledOnce();
	expect(boot.removeUnlock).not.toHaveBeenCalled();
	boot.ws.onAuthFailure?.(boot.auth.token, 1006);
	await Promise.resolve();
	expect(reconcile).toHaveBeenCalledOnce();
	expect(retry).toHaveBeenCalledOnce();
	view.unmount();
	expect(boot.ws.onAuthFailure).toBeNull();
	expect(boot.removeUnlock).toHaveBeenCalledOnce();
});
