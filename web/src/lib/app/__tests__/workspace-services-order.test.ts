import { afterEach, describe, expect, it, vi } from 'vitest';
import { createAppShellStore } from '$lib/stores/app-shell.svelte.js';
import { createChatSessionsStore } from '$lib/chat/sessions/chat-sessions.svelte.js';
import { createGhCapabilityStore } from '$lib/git/pull-requests/gh-capability.svelte.js';
import { createLocalSettingsStore } from '$lib/stores/local-settings.svelte.js';
import { createModelCatalogStore } from '$lib/agents/model-catalog-store.svelte.js';
import { ExecutorsStore } from '$lib/executors/executors-store.svelte.js';
import { localExecutor } from '$lib/executors/__tests__/fixtures';
import { createNavigationStore } from '$lib/stores/navigation.js';
import { createNotificationsStore } from '$lib/stores/notifications.svelte.js';
import { createChatBoardInvalidationHub } from '$lib/chat-board/catalog/chat-board-invalidation-hub.js';
import { TicketsInvalidationHub } from '$lib/tickets/catalog/tickets-invalidation-hub.js';
import { WorkspaceInteractionGate } from '$lib/workspace/workspace-interaction-gate.svelte.js';
import { createWorkspaceServices, type WorkspaceServices } from '../workspace-services.js';

const tracing = vi.hoisted(() => {
	const events: string[] = [];
	let scope = '';
	const note = (event: string) => events.push(scope ? `${event} (${scope})` : event);
	const within = <T>(next: string, run: () => T): T => {
		const caller = scope;
		scope = next;
		try {
			return run();
		} finally {
			scope = caller;
		}
	};
	function traced(name: string, exported: string, disposal?: string) {
		return async (importOriginal: <T>() => Promise<T>) => {
			const actual = await importOriginal<Record<string, unknown>>();
			const original = actual[exported];
			if (typeof original !== 'function') throw new Error(`${exported} is not exported`);
			const instrument = (instance: object) => {
				if (!disposal) return instance;
				const dispose = Reflect.get(instance, disposal) as (...args: unknown[]) => unknown;
				Reflect.set(instance, disposal, (...args: unknown[]) => {
					note(`dispose ${name}`);
					return within(`disposing ${name}`, () => dispose.apply(instance, args));
				});
				return instance;
			};
			const create = (instance: () => object) => {
				note(`create ${name}`);
				return within(`creating ${name}`, () => instrument(instance()));
			};
			return {
				...actual,
				[exported]: new Proxy(original, {
					construct: (target, args, newTarget) =>
						create(() => Reflect.construct(target, args, newTarget)),
					apply: (target, thisArg, args) => create(() => Reflect.apply(target, thisArg, args)),
				}),
			};
		};
	}
	return {
		events,
		service: (name: string, disposal?: string) => traced(name, name, disposal),
		product: (name: string, factory: string, disposal?: string) => traced(name, factory, disposal),
		subscription(target: object, method: string, label: string) {
			const subscribe = Reflect.get(target, method) as (...args: unknown[]) => () => void;
			Reflect.set(target, method, function (this: unknown, ...args: unknown[]) {
				note(`start ${label}`);
				const unsubscribe = subscribe.apply(this, args);
				return () => {
					note(`stop ${label}`);
					unsubscribe();
				};
			});
		},
	};
});

vi.mock(
	'$lib/workspace/workspace-layout.svelte.js',
	tracing.product('WorkspaceLayoutStore', 'createWorkspaceLayoutStore'),
);
vi.mock(
	'$lib/workspace/workspace-layout-persistence.js',
	tracing.service('WorkspaceLayoutPersistence', 'destroy'),
);
vi.mock(
	'$lib/project-paths/project-resolution-store.svelte.js',
	tracing.service('ProjectResolutionStore', 'destroy'),
);
vi.mock(
	'$lib/workspace/workspace-context.svelte.js',
	tracing.product('WorkspaceContextStore', 'createWorkspaceContextStore'),
);
vi.mock(
	'$lib/terminal/sessions/terminal-registry.svelte.js',
	tracing.service('TerminalRegistry', 'destroy'),
);
vi.mock(
	'$lib/browser/tabs/browser-tab-registry.svelte.js',
	tracing.service('BrowserTabRegistry', 'destroy'),
);
vi.mock(
	'$lib/workspace/workspace-interaction-gate.svelte.js',
	tracing.service('WorkspaceInteractionGate'),
);
vi.mock(
	'$lib/workspace/workspace-host-geometry.svelte.js',
	tracing.service('WorkspaceHostGeometryState'),
);
vi.mock(
	'$lib/workspace/window-dnd.svelte.js',
	tracing.service('WorkspaceWindowDndController', 'endDrag'),
);
vi.mock('$lib/workspace/transient-layers.svelte.js', tracing.service('TransientLayerRegistry'));
vi.mock(
	'$lib/workspace/surface-frame-registry.js',
	tracing.service('SurfaceFrameRegistry', 'destroy'),
);
vi.mock(
	'$lib/git/surface/git-quick-summary.svelte.js',
	tracing.service('GitQuickSummaryStore', 'destroy'),
);
vi.mock('$lib/git/surface/git-mutations.svelte.js', tracing.service('GitMutationCoordinator'));
vi.mock(
	'$lib/git/targets/git-branch-selector-state.svelte.js',
	tracing.service('GitBranchSelectorState', 'destroy'),
);
vi.mock(
	'$lib/git/review/git-review-display-settings.svelte.js',
	tracing.service('GitReviewDisplaySettingsStore'),
);
vi.mock(
	'$lib/git/review/git-comparison-preferences.js',
	tracing.service('LocalGitComparisonPreferences'),
);
vi.mock(
	'$lib/app/singleton-surfaces.svelte.js',
	tracing.service('SingletonSurfaceRegistry', 'destroy'),
);
vi.mock(
	'$lib/app/workspace-domain-bindings.svelte.js',
	tracing.service('WorkspaceDomainBindings', 'destroy'),
);
vi.mock('$lib/app/directory-link-opener.js', tracing.service('DirectoryLinkOpener', 'destroy'));
vi.mock(
	'$lib/files/sessions/file-session-registry.svelte.js',
	tracing.service('FileSessionRegistry', 'destroyAll'),
);
vi.mock(
	'$lib/workflows/workflow-workspace-factory.js',
	tracing.product('WorkflowWorkspace', 'createWorkflowWorkspace', 'destroy'),
);
vi.mock(
	'$lib/workspace/workspace-transition-arbiter.js',
	tracing.service('WorkspaceTransitionArbiter'),
);
vi.mock('$lib/workspace/workspace-coordinator.svelte.js', tracing.service('WorkspaceCoordinator'));
vi.mock('$lib/git/surface/git-view-launcher.js', tracing.service('GitViewLauncher'));
vi.mock(
	'$lib/workspace/terminal-layout-binding.js',
	tracing.service('TerminalLayoutBinding', 'destroy'),
);
vi.mock('$lib/app/workbench-commands.svelte.js', tracing.service('WorkbenchCommandRegistry'));
vi.mock('$lib/workspace/workspace-shortcuts.js', tracing.service('WorkspaceShortcutDispatcher'));

const lifecycle = [
	'create WorkspaceLayoutStore',
	'create WorkspaceLayoutPersistence',
	'create ProjectResolutionStore',
	'start project path changes',
	'create WorkspaceContextStore',
	'create TerminalRegistry',
	'start executor changes (creating TerminalRegistry)',
	'create BrowserTabRegistry',
	'start executor changes (creating BrowserTabRegistry)',
	'create WorkspaceInteractionGate',
	'create WorkspaceHostGeometryState',
	'create WorkspaceWindowDndController',
	'start workspace drag cancellation',
	'create TransientLayerRegistry',
	'create SurfaceFrameRegistry',
	'create GitQuickSummaryStore',
	'create GitMutationCoordinator',
	'create GitBranchSelectorState',
	'create GitReviewDisplaySettingsStore',
	'create LocalGitComparisonPreferences',
	'create SingletonSurfaceRegistry',
	'create WorkspaceDomainBindings',
	'create DirectoryLinkOpener',
	'create FileSessionRegistry',
	'create WorkflowWorkspace',
	'create WorkspaceTransitionArbiter',
	'create WorkspaceCoordinator',
	'start chat list fetch start',
	'start chat list refresh',
	'create GitViewLauncher',
	'create TerminalLayoutBinding',
	'create WorkbenchCommandRegistry',
	'create WorkspaceShortcutDispatcher',
	'start executor changes',
	'dispose DirectoryLinkOpener',
	'stop chat list fetch start',
	'stop chat list refresh',
	'stop executor changes',
	'dispose WorkspaceWindowDndController',
	'stop workspace drag cancellation',
	'dispose WorkspaceDomainBindings',
	'dispose TerminalLayoutBinding',
	'dispose TerminalRegistry',
	'stop executor changes (disposing TerminalRegistry)',
	'dispose BrowserTabRegistry',
	'stop executor changes (disposing BrowserTabRegistry)',
	'dispose FileSessionRegistry',
	'dispose WorkflowWorkspace',
	'dispose SurfaceFrameRegistry',
	'dispose SingletonSurfaceRegistry',
	'dispose GitQuickSummaryStore',
	'dispose GitBranchSelectorState',
	'stop project path changes',
	'dispose ProjectResolutionStore',
	'dispose WorkspaceLayoutPersistence',
];

describe('workspace service lifecycle order', () => {
	let services: WorkspaceServices | null = null;
	let localSettings: ReturnType<typeof createLocalSettingsStore> | null = null;

	afterEach(() => {
		services?.destroy();
		services = null;
		localSettings?.destroy();
		localSettings = null;
		localStorage.clear();
	});

	it('creates, starts and disposes the services in a fixed order', () => {
		const chatSessions = createChatSessionsStore();
		const executors = new ExecutorsStore();
		executors.applySnapshot([localExecutor]);
		tracing.subscription(chatSessions, 'onProjectPathChanged', 'project path changes');
		tracing.subscription(
			WorkspaceInteractionGate.prototype,
			'register',
			'workspace drag cancellation',
		);
		tracing.subscription(chatSessions, 'onChatListFetchStart', 'chat list fetch start');
		tracing.subscription(chatSessions, 'onChatListRefresh', 'chat list refresh');
		tracing.subscription(executors, 'onChanged', 'executor changes');
		localSettings = createLocalSettingsStore();

		services = createWorkspaceServices({
			executors,
			localProjectBasePath: () => '/workspace',
			appShell: createAppShellStore(),
			chatBoardInvalidations: createChatBoardInvalidationHub(),
			ticketsInvalidations: new TicketsInvalidationHub(),
			chatSessions,
			ghCapability: createGhCapabilityStore(),
			localSettings,
			modelCatalog: createModelCatalogStore(),
			navigation: createNavigationStore(),
			notifications: createNotificationsStore(),
			terminalIdentity: { clientId: null },
			ws: {
				browserPreviewParent: null,
				isConnected: false,
				sendMessage: () => false,
				addMessageConsumer: () => () => undefined,
				onConnectionChange: () => () => undefined,
			},
			getRouteIdentity: () => '/',
			onTerminalLauncherDismissed: () => {},
			isTerminalLauncherDismissed: () => false,
			workspaceLayoutRaw: null,
		});
		services.destroy();
		services = null;

		expect(tracing.events).toEqual(lifecycle);
	});
});
