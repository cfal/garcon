import { WORKFLOW_SEMANTICS } from '$shared/workflow-types';
import type { WorkflowCaptureResponse } from '$shared/workflow-capture';
import { workflowWorkspaceHarness } from '$lib/workflows/__tests__/workflow-workspace-harness';
import CloseGuardHost from './CloseGuardHost.svelte';
import { tick } from 'svelte';
import { render } from '@testing-library/svelte';
import WorkspaceFocusObserver from './WorkspaceFocusObserver.svelte';
import type { ChatSurfaceTransfer } from '../chat-surface-transfer';
import type { CanvasController } from '$lib/chat-canvas/canvas-controller.svelte';
import type { TicketsController } from '$lib/tickets/catalog/tickets-controller.svelte';
import { ticketTestHarness } from '$lib/components/tickets/__tests__/ticket-test-harness';
import { describe, expect, it, vi } from 'vitest';
import { createWorkspaceLayoutStore, reduceWorkspaceLayout } from '../workspace-layout.svelte';
import { WorkspaceInteractionGate } from '../workspace-interaction-gate.svelte';
import { TransientLayerRegistry } from '../transient-layers.svelte';
import { WorkspaceCoordinator, type WorkspaceCoordinatorDeps } from '../workspace-coordinator.svelte';
import { WorkspaceSplitBlockedError } from '../workspace-split-blocked-error';
import { WorkspaceTransitionArbiter } from '../workspace-transition-arbiter';
import {
	WORKSPACE_WINDOW_RESOURCE_CEILING,
	browserSurfaceId,
	chatViewSurfaceId,
	fileSurfaceId,
	portableSingletonDescriptor,
	terminalSurfaceId,
	workflowEditorSurface,
	workflowRunSurface,
	type WorkspaceLayoutMutation,
	type WorkspaceWindowId,
} from '../surface-types';
import { CANONICAL_CHAT_SURFACE_ID, CANONICAL_FILES_SURFACE_ID } from '../canonical-layout';
import {
	windowIdOfSurface,
	windowNodeById,
	collectWindowNodes,
	computeWindowRects,
} from '../window-tree';
import { findWorkspaceChatPlacement } from '../placement/conversation-placement';
import type { TerminalMetadata } from '$shared/terminal';
import type {
	TerminalAttachmentState,
	TerminalRegistry,
} from '$lib/terminal/sessions/terminal-registry.svelte.js';
import type { TerminalExecutorInventory } from '$lib/terminal/sessions/terminal-registry-types.js';
import { SurfaceFrameRegistry } from '../surface-frame-registry';
import { SurfaceFrameBridge } from '../surface-frame-context';
import { WorkspaceShortcutDispatcher, type WorkspaceShortcutDeps } from '../workspace-shortcuts';
import { inertClipboardShortcutPorts } from '../../../test/clipboard-shortcuts';
import type { WorkspaceLayoutSnapshot } from '../surface-types';
import {
	resolveWorkspaceSplitAdmission,
	workspaceWindowsFitHost,
	type WorkspaceHostSize,
	type WorkspaceWindowsFitResolver,
	type WorkspacePartitionRatioBoundsResolver,
	type WorkspaceSplitAdmissionResolver,
} from '../window-geometry-policy';
import { resolveUnmeasuredWorkspaceSplit } from './workspace-geometry-test-fixtures';
import { WorkspacePresentationController } from '../workspace-presentation-controller.svelte';
import type { ProjectTarget } from '$shared/project-resolution';
import type {
	ProjectResolutionLease,
	ProjectResolutionSnapshot,
} from '$lib/project-paths/project-resolution-store.svelte.js';
import type { ProjectResolver } from '../workspace-project-path-resolution';
import type { WorkspaceWorkflows } from '../workspace-resource-ports';
import { AppShellChatNavigationController } from '$lib/components/layout/app-shell-chat-navigation-controller.svelte.js';
import { TerminalLayoutBinding } from '../terminal-layout-binding.js';

function terminalMetadata(terminalId: string): TerminalMetadata {
	return {
		terminalId,
		displaySequence: 1,
		title: null,
		initialWorkingDirectory: '/workspace',
		processStatus: 'running',
		attachmentStatus: 'attached',
		createdAt: '2026-07-13T00:00:00.000Z',
		exitCode: null,
		latestOutputSequence: 0,
	};
}

function windowTabs(snapshot: WorkspaceLayoutSnapshot, windowId: string) {
	const workspaceWindow = windowNodeById(snapshot.desktopRoot, windowId as WorkspaceWindowId);
	if (!workspaceWindow) throw new Error(`Window missing in test: ${windowId}`);
	return workspaceWindow.tabs;
}

function windowCountOf(snapshot: WorkspaceLayoutSnapshot): number {
	return collectWindowNodes(snapshot.desktopRoot).length;
}

function createHarness(
	options: {
		confirmDestructive?: (sessionId: string, reason?: string) => Promise<boolean>;
		terminate?: (terminalId: string, requestId: string) => Promise<void>;
		surfaceFrames?: SurfaceFrameRegistry;
		fileEditor?: { prepareRendererTransfer(): void };
		filePendingMutationCount?: number;
		commitCanClose?: boolean;
		canvas?: Pick<CanvasController, 'prepareClose'>;
		tickets?: TicketsController;
		pendingGitSurfaceIds?: readonly string[];
		terminalPrepareRendererTransfer?: (terminalId: string) => void;
		initialActiveSurfaceId?: string;
		onLayoutChanged?: (snapshot: WorkspaceLayoutSnapshot) => void;
		onTerminalLauncherDismissed?: () => void;
		failLayoutPublishAt?: number;
		includePortableTabs?: boolean;
		resolveSplitAdmission?: WorkspaceSplitAdmissionResolver;
		windowsFitHost?: WorkspaceWindowsFitResolver;
		hostSize?: WorkspaceHostSize;
		resolvePartitionRatioBounds?: WorkspacePartitionRatioBoundsResolver;
		currentProjectTarget?: ProjectTarget | null;
		projectResolution?: ProjectResolver;
		workflows?: WorkspaceWorkflows;
	} = {},
) {
	const layout = createWorkspaceLayoutStore();
	if (options.includePortableTabs !== false) {
		layout.publish(
			layout.revision,
			reduceWorkspaceLayout(layout.snapshot, [
				{
					type: 'register-surface',
					surface: portableSingletonDescriptor('git'),
					windowId: 'window-main',
				},
				{
					type: 'register-surface',
					surface: portableSingletonDescriptor('pull-requests'),
					windowId: 'window-main',
				},
				{
					type: 'activate-window-tab',
					windowId: 'window-main',
					surfaceId: CANONICAL_CHAT_SURFACE_ID,
				},
			]),
		);
	}
	if (options.initialActiveSurfaceId) {
		layout.publish(
			layout.revision,
			reduceWorkspaceLayout(layout.snapshot, [
				{
					type: 'activate-window-tab',
					windowId: 'window-main',
					surfaceId: options.initialActiveSurfaceId,
				},
			]),
		);
	}
	const workspaceInteractionGate = new WorkspaceInteractionGate();
	const confirmDestructive = options.confirmDestructive ?? vi.fn(async () => true);
	const fileCloseReleases: Array<ReturnType<typeof vi.fn>> = [];
	const confirmDestructiveViews = vi.fn(async (sessionIds: readonly string[]) => {
		for (const sessionId of sessionIds)
			if (!(await confirmDestructive(sessionId, 'close'))) return false;
		return true;
	});
	const files = {
		confirmDestructive,
		confirmDestructiveViews,
		prepareDestructiveViews: vi.fn(async (sessionIds: readonly string[]) => {
			if (!(await confirmDestructiveViews(sessionIds))) return null;
			const release = vi.fn();
			fileCloseReleases.push(release);
			return release;
		}),
		destroy: vi.fn(),
		get: vi.fn(() =>
			options.fileEditor || options.filePendingMutationCount !== undefined
				? {
						editor: options.fileEditor ?? null,
						mutationGuarded: (options.filePendingMutationCount ?? 0) > 0,
					}
				: null,
		),
	};
	let createdTerminals = 0;
	const createTerminal = vi.fn<TerminalRegistry['create']>(
		async () => `terminal-${++createdTerminals}`,
	);
	const terminals = {
		displayName: (metadata: TerminalMetadata) =>
			metadata.title ?? `Local ${metadata.displaySequence}`,
		executorIdFor: vi.fn((_terminalId: string) => 'local'),
		sessions: {} as Record<
			string,
			{
				metadata: TerminalMetadata;
				attachmentState: TerminalAttachmentState;
			}
		>,
		requestTermination: options.terminate ?? vi.fn(async () => undefined),
		disposeTerminatedSession: vi.fn(),
		async create(...args: Parameters<TerminalRegistry['create']>): Promise<string> {
			const terminalId = await createTerminal(...args);
			terminals.sessions[terminalId] ??= {
				metadata: terminalMetadata(terminalId),
				attachmentState: 'detached',
			};
			return terminalId;
		},
		pendingCreates: {} as Record<string, { requestedInitialWorkingDirectory: string | null; executorId: string }>,
		executorInventories: {} as Record<string, TerminalExecutorInventory>,
		get orderedSessions() { return Object.values(this.sessions); },
		list: vi.fn(async (_executorId?: string) => {}),
		prepareRendererTransfer:
			options.terminalPrepareRendererTransfer ?? vi.fn((_terminalId: string) => undefined),
	};
	const appShell = { isMobile: false, requestComposerFocus: vi.fn() };
	const commit = {
		canClose: options.commitCanClose ?? true,
		retainedDraftCount: 0,
		discardDrafts: vi.fn(),
	};
	const singletons = {
		commit,
		commitIfPresent: () => commit,
		chatCanvasIfPresent: () => options.canvas ?? null,
		ticketsIfPresent: () => options.tickets ?? null,
		tickets: () => {
			if (!options.tickets) throw new Error('Synthetic tickets controller not configured');
			return options.tickets;
		},
		setPresentationVisible: vi.fn(),
		disposeSurface: vi.fn(),
	};
	const transientLayers = new TransientLayerRegistry(workspaceInteractionGate);
	let publishCount = 0;
	const commitPort = options.failLayoutPublishAt
		? {
				publish(expectedRevision: number, next: WorkspaceLayoutSnapshot) {
					publishCount += 1;
					if (publishCount === options.failLayoutPublishAt) {
						throw new Error('layout publication failed');
					}
					return layout.publish(expectedRevision, next);
				},
			}
		: layout;
	const coordinator = new WorkspaceCoordinator({
		arbiter: new WorkspaceTransitionArbiter(layout, commitPort),
		terminals,
		workspaceContext: {
			current: null,
			get currentTarget() {
				return options.currentProjectTarget ?? null;
			},
		},
		projectResolution: options.projectResolution ?? { retain: vi.fn(() => { throw new Error('Unexpected project resolution'); }) },
		appShell,
		workspaceInteractionGate,
		transientLayers,
		files,
		workflows: options.workflows ?? {
			needsCloseConfirmation: () => false,
			captureDraftClose: () => null,
			disposeSurface: () => {},
			reconcileRunSessions: () => {},
			draft: () => null,
			run: () => null,
		},
		singletons,
		gitMutations: {
			pendingCount: (surfaceId: string) =>
				options.pendingGitSurfaceIds?.includes(surfaceId) ? 1 : 0,
		},
		surfaceFrames: options.surfaceFrames,
		resolveSplitAdmission: options.resolveSplitAdmission ?? resolveUnmeasuredWorkspaceSplit,
		windowsFitHost: options.windowsFitHost ?? (() => true),
		getHostSize: () => options.hostSize ?? null,
		resolvePartitionRatioBounds: options.resolvePartitionRatioBounds ?? (() => null),
		getRouteIdentity: () => '/',
		onLayoutChanged: options.onLayoutChanged,
		onTerminalLauncherDismissed: options.onTerminalLauncherDismissed,
	} satisfies WorkspaceCoordinatorDeps);
	return {
		coordinator,
		files,
		fileCloseReleases,
		layout,
		terminals: { ...terminals, create: createTerminal },
		appShell,
		singletons,
		workspaceInteractionGate,
		transientLayers,
	};
}

describe('tiling chats', () => {
	it('replaces the visible grid in one publication without losing chat bindings or other tabs', async () => {
		const { coordinator, layout, files } = createHarness({ hostSize: { width: 720, height: 240 } });
		await coordinator.showChatInWindow('retained', 'window-files');
		await coordinator.placeFileSession('open', { type: 'window', windowId: 'window-files' });
		await coordinator.openChatInNewWindow('idle', 'window-main');
		const extra = coordinator.currentWindowId;
		await coordinator.placeFileSession('edited', { type: 'window', windowId: extra });
		await coordinator.enterWindowFullscreen(extra);
		const revision = layout.revision;
		expect(await coordinator.tileChats(['retained', 'new', 'omitted'])).toBe(2);
		expect(layout.revision).toBe(revision + 1);
		expect(coordinator.focusedChatId).toBe('retained');
		expect(layout.snapshot.fullscreenWindowId).toBeNull();
		const visible = collectWindowNodes(layout.snapshot.desktopRoot).map((window) => [
			window.id, layout.surface(window.tabs.activeId),
		]);
		expect(visible).toMatchObject([
			['window-main', { type: 'chat', chatId: 'new' }],
			['window-files', { type: 'chat', chatId: 'retained' }],
		]);
		const retainedChat = chatViewSurfaceId('window-files');
		const openFile = fileSurfaceId('open');
		const movedFile = fileSurfaceId('edited');
		expect(windowTabs(layout.snapshot, 'window-files')).toEqual({
			activeId: retainedChat,
			order: [retainedChat, CANONICAL_FILES_SURFACE_ID, openFile],
			mru: [retainedChat, openFile, CANONICAL_FILES_SURFACE_ID],
		});
		expect(windowTabs(layout.snapshot, 'window-main').order.at(-1)).toBe(movedFile);
		expect(files.destroy).not.toHaveBeenCalled();
	});

	it('leaves all panes alone while a file is being closed', async () => {
		const guard = Promise.withResolvers<boolean>();
		const { coordinator, layout } = createHarness({ confirmDestructive: () => guard.promise });
		await coordinator.placeFileSession('edited', { type: 'window', windowId: 'window-files' });
		const closing = coordinator.closeSurface(fileSurfaceId('edited'));
		const revision = layout.revision;
		await expect(coordinator.tileChats(['working'])).rejects.toThrow('Try tiling again');
		expect(layout.revision).toBe(revision);
		guard.resolve(false);
		expect(await closing).toBe(false);
	});

	it('fits the current host at publication time and keeps focus on a surviving pane', async () => {
		const options = { hostSize: { width: 360, height: 240 } };
		const { coordinator } = createHarness(options);
		await coordinator.showChatInWindow('focused', 'window-files');
		const tiling = coordinator.tileChats(['one', 'focused', 'three', 'four']);
		options.hostSize = { width: 1440, height: 240 };
		expect(await tiling).toBe(4);
		expect(coordinator.currentWindowId).toBe('window-files');
		expect(coordinator.focusedChatId).toBe('focused');
	});

	it('focuses the priority chat when the previously focused pane gets a different chat', async () => {
		const { coordinator } = createHarness({ hostSize: { width: 720, height: 240 } });
		await coordinator.showChatInWindow('waiting', 'window-main');
		await coordinator.showChatInWindow('previous', 'window-files');
		expect(await coordinator.tileChats(['waiting', 'running', 'previous'])).toBe(2);
		expect(coordinator.focusedChatId).toBe('waiting');
		expect(coordinator.currentWindowId).toBe('window-main');
	});

	it('does nothing for an empty list and presents only the first chat on mobile', async () => {
		const { coordinator, layout } = createHarness();
		const revision = layout.revision;
		expect(await coordinator.tileChats([])).toBe(0);
		expect(layout.revision).toBe(revision);
		await coordinator.enterMobilePresentation();
		expect(await coordinator.tileChats(['first', 'second'])).toBe(1);
		expect(coordinator.focusedChatId).toBe('first');
		expect(coordinator.windowCount).toBe(2);
	});

	it('presents an already placed chat on mobile without replacing the focused chat', async () => {
		const { coordinator, layout } = createHarness();
		await coordinator.showChatInWindow('working', 'window-files');
		await coordinator.showChatInWindow('focused', 'window-main');
		await coordinator.enterMobilePresentation();
		expect(await coordinator.tileChats(['working', 'other'])).toBe(1);
		expect(layout.snapshot.mobileActiveSurfaceId).toBe(chatViewSurfaceId('window-files'));
		expect(layout.surface(CANONICAL_CHAT_SURFACE_ID)).toMatchObject({ chatId: 'focused' });
	});
});

async function populateWindowLimitFixture(coordinator: WorkspaceCoordinator): Promise<void> {
	await coordinator.openSingleton('git-history');
	await coordinator.openSingleton('git-compare');
	await coordinator.openSingleton('files');
	for (let index = 4; index < WORKSPACE_WINDOW_RESOURCE_CEILING; index++) {
		await coordinator.openChatInNewWindow(`capacity-chat-${index}`, 'window-main', 'bottom');
	}
}

function createShortcutDispatcher(
	workspace: WorkspaceCoordinator,
	transients: TransientLayerRegistry,
	overrides: Partial<Omit<WorkspaceShortcutDeps, 'workspace' | 'transients'>> = {},
): WorkspaceShortcutDispatcher {
	return new WorkspaceShortcutDispatcher({
		workspace,
		transients,
		appShell: {
			openSettings: vi.fn(),
			requestNewChat: vi.fn(),
			openSidebarSearch: vi.fn(),
			requestDeleteSelectedChat: vi.fn(),
			requestRenameSelectedChat: vi.fn(),
			requestRenameRun: vi.fn(),
		},
		navigation: { requestNavigateChatAbove: vi.fn(), requestNavigateChatBelow: vi.fn() },
		commands: { execute: vi.fn(async () => true), isEnabled: () => true },
		localSettings: { globalShortcuts: {} },
		clipboard: inertClipboardShortcutPorts,
		onError: vi.fn(),
		...overrides,
	});
}

function openMenuLayer(transientLayers: TransientLayerRegistry): () => void {
	const element = document.createElement('div');
	document.body.append(element);
	const unregister = transientLayers.register({
		id: 'synthetic-menu-layer',
		kind: 'menu',
		modality: 'nonmodal',
		isOpen: () => true,
		element: () => element,
		onEscape: () => true,
		restoreFocus: () => {},
	});
	return () => {
		unregister();
		element.remove();
	};
}

describe('WorkspaceCoordinator', () => {
	it.each([false, true])('opens ticket references repeatedly with mobile=%s', async (isMobile) => {
		const { controller } = ticketTestHarness();
		try {
			const { coordinator, layout } = createHarness({ tickets: controller });
			if (isMobile) await coordinator.enterMobilePresentation();
			const select = vi.spyOn(controller, 'select').mockImplementation(() => {});
			for (const id of ['G-2', 'G-7', 'G-2']) await coordinator.openTicket(id);
			expect(select.mock.calls).toEqual([['G-2'], ['G-7'], ['G-2']]);
			expect(layout.surface('singleton:tickets')).not.toBeNull();
			if (isMobile) expect(layout.snapshot.mobileActiveSurfaceId).toBe('singleton:tickets');
		} finally {
			controller.dispose();
		}
	});

	it.each(['tab', 'window', 'other-windows'] as const)(
		'guards retained Tickets drafts before closing %s',
		async (kind) => {
			const { controller } = ticketTestHarness();
			controller.setPresentationVisible(true);
			await controller.refresh();
			await controller.beginCreate(null);
			controller.createDraft!.setField('title', 'Retained synthetic draft');
			try {
				const { coordinator, layout, singletons } = createHarness({ tickets: controller });
				await coordinator.openSingletonAsTab('tickets', 'window-files');
				const close = () => {
					if (kind === 'tab') return coordinator.closeSurface('singleton:tickets');
					if (kind === 'window') return coordinator.closeWindow('window-files');
					return coordinator.closeOtherWindows('window-main');
				};
				const canceled = close();
				await vi.waitFor(() =>
					expect(coordinator.closeGuardRequest?.surfaceId).toBe('singleton:tickets'),
				);
				coordinator.resolveCloseGuard(false);
				expect(await canceled).toBe(false);
				expect(layout.surface('singleton:tickets')).not.toBeNull();
				expect(singletons.disposeSurface).not.toHaveBeenCalledWith('tickets');
				const confirmed = close();
				await vi.waitFor(() => expect(coordinator.closeGuardRequest).not.toBeNull());
				coordinator.resolveCloseGuard(true);
				expect(await confirmed).toBe(true);
				expect(singletons.disposeSurface).toHaveBeenCalledWith('tickets');
			} finally {
				controller.dispose();
			}
		},
	);
	it.each(['tab', 'window', 'other-windows', 'mobile'] as const)(
		'awaits Canvas preservation before closing %s',
		async (kind) => {
			const admission = Promise.withResolvers<(() => void) | null>();
			const release = vi.fn();
			const canvas = { prepareClose: vi.fn(() => admission.promise) } satisfies Pick<
				CanvasController,
				'prepareClose'
			>;
			const { coordinator, layout, singletons } = createHarness({ canvas });
			if (kind === 'mobile') {
				await coordinator.enterMobilePresentation();
				await coordinator.focusMobileSingleton('chat-canvas');
			} else await coordinator.openSingletonAsTab('chat-canvas', 'window-files');
			let closing: Promise<boolean>;
			if (kind === 'tab' || kind === 'mobile')
				closing = coordinator.closeSurface('singleton:chat-canvas');
			else if (kind === 'window') closing = coordinator.closeWindow('window-files');
			else closing = coordinator.closeOtherWindows('window-main');
			expect(canvas.prepareClose).toHaveBeenCalledOnce();
			expect(layout.surface('singleton:chat-canvas')).not.toBeNull();
			expect(singletons.disposeSurface).not.toHaveBeenCalledWith('chat-canvas');
			admission.resolve(release);
			expect(await closing).toBe(true);
			expect(layout.surface('singleton:chat-canvas')).toBeNull();
			expect(singletons.disposeSurface).toHaveBeenCalledWith('chat-canvas');
			expect(release).toHaveBeenCalledOnce();
		},
	);

	it.each(['tab', 'window', 'other-windows', 'mobile'] as const)(
		'retains Canvas when preservation denies closing %s',
		async (kind) => {
			const canvas = { prepareClose: vi.fn(async () => null) } satisfies Pick<
				CanvasController,
				'prepareClose'
			>;
			const { coordinator, layout, singletons } = createHarness({ canvas });
			if (kind === 'mobile') {
				await coordinator.enterMobilePresentation();
				await coordinator.focusMobileSingleton('chat-canvas');
			} else await coordinator.openSingletonAsTab('chat-canvas', 'window-files');
			let closed: boolean;
			if (kind === 'tab' || kind === 'mobile')
				closed = await coordinator.closeSurface('singleton:chat-canvas');
			else if (kind === 'window') closed = await coordinator.closeWindow('window-files');
			else closed = await coordinator.closeOtherWindows('window-main');
			expect(closed).toBe(false);
			expect(layout.surface('singleton:chat-canvas')).not.toBeNull();
			expect(singletons.disposeSurface).not.toHaveBeenCalledWith('chat-canvas');
			if (kind === 'mobile')
				expect(layout.snapshot.mobileActiveSurfaceId).toBe('singleton:chat-canvas');
		},
	);

	it('releases Canvas close admission when another file cancels window destruction', async () => {
		const release = vi.fn();
		const canvas = { prepareClose: vi.fn(async () => release) } satisfies Pick<
			CanvasController,
			'prepareClose'
		>;
		const { coordinator, layout } = createHarness({
			canvas,
			confirmDestructive: async () => false,
		});
		await coordinator.openSingletonAsTab('chat-canvas', 'window-files');
		await coordinator.placeFileSession('edited', { type: 'window', windowId: 'window-files' });
		expect(await coordinator.closeWindow('window-files')).toBe(false);
		expect(release).toHaveBeenCalledOnce();
		expect(layout.surface('singleton:chat-canvas')).not.toBeNull();
	});

	it('releases Canvas close admission after retrying failed layout publication', async () => {
		const release = vi.fn();
		const canvas = { prepareClose: vi.fn(async () => release) } satisfies Pick<
			CanvasController,
			'prepareClose'
		>;
		const { coordinator, layout } = createHarness({ canvas, failLayoutPublishAt: 2 });
		await coordinator.openSingletonAsTab('chat-canvas', 'window-files');
		await expect(coordinator.closeSurface('singleton:chat-canvas')).resolves.toBe(true);
		expect(release).toHaveBeenCalledOnce();
		expect(layout.surface('singleton:chat-canvas')).toBeNull();
	});

	it('reuses Chat in another window when its requested anchor no longer exists', async () => {
		const { coordinator, layout } = createHarness();
		await coordinator.showChatInCurrentWindow('chat-a');
		await coordinator.closeWindow('window-files');
		await expect(coordinator.openChatBeside('chat-a', 'window-files')).resolves.toBe('window-main');
		expect(windowCountOf(layout.snapshot)).toBe(1);
	});

	it('opens alongside by reusing the existing Chat on mobile', async () => {
		const { coordinator, layout, appShell } = createHarness();
		await coordinator.showChatInCurrentWindow('chat-a');
		await coordinator.openSingletonAsTab('chat-canvas', 'window-main');
		appShell.isMobile = true;
		await coordinator.enterMobilePresentation();
		await expect(coordinator.openChatBeside('chat-a', 'window-main')).resolves.toBe('window-main');
		expect(windowCountOf(layout.snapshot)).toBe(2);
		expect(windowTabs(layout.snapshot, 'window-main').activeId).toBe(
			chatViewSurfaceId('window-main'),
		);
	});

	it('preserves the Chat and Canvas tabs when splitting alongside is blocked', async () => {
		const { coordinator, layout } = createHarness();
		await coordinator.showChatInCurrentWindow('chat-a');
		await coordinator.openSingletonAsTab('chat-canvas', 'window-main');
		await coordinator.enterWindowFullscreen('window-main');
		await expect(coordinator.openChatBeside('chat-a', 'window-main')).rejects.toBeInstanceOf(
			WorkspaceSplitBlockedError,
		);
		expect(layout.surface(chatViewSurfaceId('window-main'))).toMatchObject({ chatId: 'chat-a' });
		expect(windowTabs(layout.snapshot, 'window-main').activeId).toBe('singleton:chat-canvas');
	});

	it('rolls back a failed alongside transfer publication', async () => {
		const { coordinator, layout } = createHarness({ failLayoutPublishAt: 3 });
		const publication = { publish: vi.fn(), rollback: vi.fn() };
		coordinator.registerChatSurfaceTransferPort({ prepareChatSurfaceTransfer: () => publication });
		await coordinator.showChatInCurrentWindow('chat-a');
		await coordinator.openSingletonAsTab('chat-canvas', 'window-main');
		await expect(coordinator.openChatBeside('chat-a', 'window-main')).rejects.toThrow(
			'layout publication failed',
		);
		expect(publication.rollback).toHaveBeenCalledOnce();
		expect(layout.surface(chatViewSurfaceId('window-main'))).toMatchObject({ chatId: 'chat-a' });
	});

	it('places a file as a tab in the target window', async () => {
		const { coordinator, layout } = createHarness();

		await coordinator.placeFileSession('window-file', { type: 'window', windowId: 'window-main' });

		expect(windowTabs(layout.snapshot, 'window-main').order).toContain(
			fileSurfaceId('window-file'),
		);
		expect(windowTabs(layout.snapshot, 'window-main').activeId).toBe(fileSurfaceId('window-file'));
	});

	it('rolls back the publication when file placement fails to publish', async () => {
		const { coordinator, layout } = createHarness({
			failLayoutPublishAt: 1,
		});
		const publication = { publish: vi.fn(), rollback: vi.fn() };

		await expect(
			coordinator.placeFileSession(
				'failed-file',
				{ type: 'window', windowId: 'window-main' },
				publication,
			),
		).rejects.toThrow('layout publication failed');

		expect(publication.publish).toHaveBeenCalledOnce();
		expect(publication.rollback).toHaveBeenCalledOnce();
		expect(layout.surface(fileSurfaceId('failed-file'))).toBeNull();
	});

	it('places a file into a new window beside the anchor', async () => {
		const { coordinator, layout } = createHarness();

		await coordinator.placeFileSession('new-window-file', {
			type: 'new-window',
			anchorWindowId: 'window-main',
		});

		expect(windowCountOf(layout.snapshot)).toBe(3);
		const windowId = windowIdOfSurface(
			layout.snapshot.desktopRoot,
			fileSurfaceId('new-window-file'),
		);
		expect(windowId).not.toBe('window-main');
		expect(windowTabs(layout.snapshot, windowId!).activeId).toBe(fileSurfaceId('new-window-file'));
	});

	it('falls back to a live window when a file destination closes before placement', async () => {
		const { coordinator, layout } = createHarness();
		await coordinator.openSingleton('git-history');
		const historyWindowId = windowIdOfSurface(
			layout.snapshot.desktopRoot,
			'singleton:git-history',
		)!;

		const closing = coordinator.closeSurface('singleton:git-history');
		const placing = coordinator.placeFileSession('stale-window', {
			type: 'window',
			windowId: historyWindowId,
		});
		await Promise.all([closing, placing]);

		expect(windowIdOfSurface(layout.snapshot.desktopRoot, fileSurfaceId('stale-window'))).toBe(
			'window-main',
		);
	});

	it('restores the exact topology after exiting fullscreen', async () => {
		const { coordinator, layout } = createHarness();
		await coordinator.openSingleton('git-history');
		const before = layout.snapshot;

		await coordinator.enterWindowFullscreen('window-main');
		expect(layout.snapshot.fullscreenWindowId).toBe('window-main');
		expect(layout.snapshot.desktopRoot).toBe(before.desktopRoot);
		expect(layout.snapshot.surfaces).toBe(before.surfaces);
		await coordinator.exitWindowFullscreen('window-main');
		expect(layout.snapshot.fullscreenWindowId).toBeNull();
		expect(layout.snapshot.desktopRoot).toBe(before.desktopRoot);
		expect(layout.snapshot.surfaces).toBe(before.surfaces);
	});

	it('toggles the current window and restores its unchanged topology', async () => {
		const { coordinator, layout } = createHarness();
		await coordinator.openSingleton('git-history');
		const windowId = coordinator.currentWindowId;
		const before = layout.snapshot;
		expect(windowId).not.toBe('window-main');

		await coordinator.toggleWindowFullscreen();
		expect(layout.snapshot.fullscreenWindowId).toBe(windowId);
		await coordinator.toggleWindowFullscreen();
		expect(layout.snapshot.fullscreenWindowId).toBeNull();
		expect(coordinator.currentWindowId).toBe(windowId);
		expect(layout.snapshot.desktopRoot).toBe(before.desktopRoot);
		expect(layout.snapshot.surfaces).toBe(before.surfaces);
	});

	it('toggles the last active window while the chat list owns focus', async () => {
		const { coordinator, layout } = createHarness();
		coordinator.activateWindow('window-files');
		coordinator.focusOwner = { kind: 'chat-list' };

		await coordinator.toggleWindowFullscreen();
		expect(layout.snapshot.fullscreenWindowId).toBe('window-files');
		await coordinator.toggleWindowFullscreen();
		expect(layout.snapshot.fullscreenWindowId).toBeNull();
	});

	it('uses an explicit button target instead of the current window', async () => {
		const { coordinator, layout } = createHarness();
		coordinator.activateWindow('window-files');

		await coordinator.toggleWindowFullscreen('window-main');
		expect(layout.snapshot.fullscreenWindowId).toBe('window-main');
		await coordinator.toggleWindowFullscreen('window-main');
		expect(layout.snapshot.fullscreenWindowId).toBeNull();
	});

	it('ignores fullscreen toggles on mobile or for a removed window', async () => {
		const { coordinator, layout } = createHarness();
		await coordinator.toggleWindowFullscreen('window-missing');
		expect(layout.snapshot.fullscreenWindowId).toBeNull();
		await coordinator.enterMobilePresentation();
		await coordinator.toggleWindowFullscreen();
		expect(layout.snapshot.fullscreenWindowId).toBeNull();
	});

	it('blocks new windows until fullscreen exits', async () => {
		const { coordinator, layout } = createHarness();
		await coordinator.enterWindowFullscreen('window-main');

		expect(layout.snapshot.fullscreenWindowId).toBe('window-main');
		await expect(coordinator.openChatInNewWindow('chat-fullscreen', 'window-main')).rejects.toMatchObject({
			message: 'Exit fullscreen to open a new window.',
		});
		expect(layout.snapshot.fullscreenWindowId).toBe('window-main');
		expect(windowCountOf(layout.snapshot)).toBe(2);
	});

	it('keeps hidden window surfaces and controllers alive while fullscreen', async () => {
		const { coordinator, layout, singletons } = createHarness();
		await coordinator.openSingleton('git-history');
		expect(windowCountOf(layout.snapshot)).toBe(3);

		await coordinator.enterWindowFullscreen('window-main');

		expect(layout.snapshot.fullscreenWindowId).toBe('window-main');
		expect(windowCountOf(layout.snapshot)).toBe(3);
		expect(layout.surface('singleton:git-history')).not.toBeNull();
		expect(singletons.disposeSurface).not.toHaveBeenCalled();
	});

	it('closes a Chat tab only when another Chat view remains', async () => {
		const { coordinator, layout } = createHarness();
		const mainChatSurfaceId = chatViewSurfaceId('window-main');

		expect(coordinator.isSurfaceCloseBlocked(mainChatSurfaceId)).toBe(true);
		await expect(coordinator.closeSurface(mainChatSurfaceId)).resolves.toBe(false);

		await coordinator.openChatInNewWindow('chat-b', 'window-main', 'right');
		expect(coordinator.isSurfaceCloseBlocked(mainChatSurfaceId)).toBe(false);
		await expect(coordinator.closeSurface(mainChatSurfaceId)).resolves.toBe(true);

		expect(layout.surface(mainChatSurfaceId)).toBeNull();
		expect(windowCountOf(layout.snapshot)).toBe(3);
		expect(
			Object.values(layout.snapshot.surfaces).filter((surface) => surface.type === 'chat'),
		).toHaveLength(1);
	});

	it('adds Chat to an exact window and publishes that destination as current', async () => {
		let coordinator: WorkspaceCoordinator | null = null;
		let observePlacement = false;
		let observed:
			| {
					currentWindowId: WorkspaceWindowId;
					lastFocusedSurfaceId: string;
			  }
			| undefined;
		const harness = createHarness({
			includePortableTabs: false,
			onLayoutChanged: () => {
				if (!observePlacement || !coordinator) return;
				observed = {
					currentWindowId: coordinator.currentWindowId,
					lastFocusedSurfaceId: coordinator.lastFocusedSurfaceId,
				};
			},
		});
		coordinator = harness.coordinator;
		const { layout } = harness;
		await coordinator.showChatInCurrentWindow('chat-a');
		await coordinator.openSingleton('git-history');
		const destinationWindowId = windowIdOfSurface(
			layout.snapshot.desktopRoot,
			'singleton:git-history',
		)!;
		const destinationSurfaceId = chatViewSurfaceId(destinationWindowId);
		observePlacement = true;

		await coordinator.showChatInWindow('chat-b', destinationWindowId);

		expect(layout.surface(chatViewSurfaceId('window-main'))).toMatchObject({ chatId: 'chat-a' });
		expect(layout.surface(destinationSurfaceId)).toMatchObject({ chatId: 'chat-b' });
		expect(windowTabs(layout.snapshot, destinationWindowId).activeId).toBe(destinationSurfaceId);
		expect(observed).toEqual({
			currentWindowId: destinationWindowId,
			lastFocusedSurfaceId: destinationSurfaceId,
		});
	});

	it('keeps a current-window Chat intent anchored when focus changes before its commit', async () => {
		const { coordinator, layout } = createHarness({ includePortableTabs: false });
		await coordinator.openSingleton('git-history');
		const otherWindowId = windowIdOfSurface(layout.snapshot.desktopRoot, 'singleton:git-history')!;
		coordinator.noteWindowChromeFocus('window-main', chatViewSurfaceId('window-main'));

		const placement = coordinator.showChatInCurrentWindow('chat-a');
		coordinator.noteWindowChromeFocus(otherWindowId, 'singleton:git-history');
		await placement;

		expect(layout.surface(chatViewSurfaceId('window-main'))).toMatchObject({ chatId: 'chat-a' });
		expect(layout.surface(chatViewSurfaceId(otherWindowId))).toBeNull();
	});

	function dropExistingChat(
		coordinator: WorkspaceCoordinator,
		snapshot: WorkspaceLayoutSnapshot,
		windowId: WorkspaceWindowId,
	) {
		return coordinator.dropSidebarConversation({
			snapshot,
			target: { kind: 'chat', chatId: 'chat-a' },
			windowId,
			zone: 'center',
			swapEnabled: true,
		});
	}

	it('swaps both Chat bindings in one publication without transiently selecting the displaced chat', async () => {
		const { coordinator, layout } = createHarness();
		await coordinator.showChatInCurrentWindow('chat-a');
		const destination = await coordinator.openChatInNewWindow('chat-b', 'window-main', 'right');
		await coordinator.focusSurface(chatViewSurfaceId('window-main'));
		const onChange = vi.fn();
		const observer = render(WorkspaceFocusObserver, { workspace: coordinator, onChange });
		await tick();
		const publications = [0, 1].map(() => ({ publish: vi.fn(), rollback: vi.fn() }));
		let transferIndex = 0;
		const prepareChatSurfaceTransfer = vi.fn((_transfer: ChatSurfaceTransfer) => {
			for (const publication of publications) {
				expect(publication.publish).not.toHaveBeenCalled();
			}
			return publications[transferIndex++];
		});
		coordinator.registerChatSurfaceTransferPort({ prepareChatSurfaceTransfer });
		const before = layout.snapshot;
		const revision = layout.revision;
		await dropExistingChat(coordinator, before, destination);
		await tick();
		expect(onChange.mock.calls.flat()).not.toContain('chat-b');
		expect(coordinator.focusedChatId).toBe('chat-a');
		expect(coordinator.currentWindowId).toBe(destination);
		expect(coordinator.composerAnchorSurfaceId).toBe(chatViewSurfaceId(destination));
		expect(layout.revision).toBe(revision + 1);
		expect(layout.snapshot.desktopRoot).toBe(before.desktopRoot);
		expect(layout.surface(chatViewSurfaceId('window-main'))).toMatchObject({ chatId: 'chat-b' });
		expect(prepareChatSurfaceTransfer.mock.calls).toEqual([
			[
				{
					sourceSurfaceId: chatViewSurfaceId('window-main'),
					destinationSurfaceId: chatViewSurfaceId(destination),
					chatId: 'chat-a',
				},
			],
			[
				{
					sourceSurfaceId: chatViewSurfaceId(destination),
					destinationSurfaceId: chatViewSurfaceId('window-main'),
					chatId: 'chat-b',
				},
			],
		]);
		for (const publication of publications) {
			expect(publication.publish).toHaveBeenCalledOnce();
			expect(publication.rollback).not.toHaveBeenCalled();
		}
		observer.unmount();
	});

	it('preserves a hidden source Chat slot when swapping into a visible Chat', async () => {
		const { coordinator, layout } = createHarness();
		await coordinator.showChatInCurrentWindow('chat-a');
		const destination = await coordinator.openChatInNewWindow('chat-b', 'window-main', 'right');
		await coordinator.focusSurface('singleton:git');
		const before = windowTabs(layout.snapshot, 'window-main');
		await dropExistingChat(coordinator, layout.snapshot, destination);
		expect(windowTabs(layout.snapshot, 'window-main')).toEqual(before);
		expect(layout.surface(chatViewSurfaceId('window-main'))).toMatchObject({ chatId: 'chat-b' });
		expect(coordinator.currentWindowId).toBe(destination);
	});

	it('swaps into the fullscreen Chat without exiting fullscreen or changing window tabs', async () => {
		const { coordinator, layout } = createHarness();
		await coordinator.showChatInCurrentWindow('chat-a');
		await coordinator.showChatInWindow('chat-b', 'window-files');
		await coordinator.enterWindowFullscreen('window-files');
		const before = layout.snapshot;

		await dropExistingChat(coordinator, before, 'window-files');

		expect(layout.snapshot.desktopRoot).toBe(before.desktopRoot);
		expect(layout.snapshot.fullscreenWindowId).toBe('window-files');
		expect(layout.surface(chatViewSurfaceId('window-main'))).toMatchObject({ chatId: 'chat-b' });
		expect(layout.surface(chatViewSurfaceId('window-files'))).toMatchObject({ chatId: 'chat-a' });
		expect(coordinator.currentWindowId).toBe('window-files');
		expect(coordinator.focusedChatId).toBe('chat-a');
		expect(coordinator.composerAnchorSurfaceId).toBe(chatViewSurfaceId('window-files'));
	});

	it('falls back to ordinary placement if the dragged Chat is no longer open', async () => {
		const { coordinator, layout } = createHarness();
		await coordinator.showChatInCurrentWindow('chat-a');
		await coordinator.showChatInWindow('chat-b', 'window-files');
		const prepareChatSurfaceTransfer = vi.fn();
		coordinator.registerChatSurfaceTransferPort({ prepareChatSurfaceTransfer });
		const swapping = dropExistingChat(coordinator, layout.snapshot, 'window-files');
		layout.publish(
			layout.revision,
			reduceWorkspaceLayout(layout.snapshot, [
				{ type: 'set-window-chat', windowId: 'window-main', chatId: 'chat-c' },
			]),
		);

		await swapping;

		expect(layout.surface(chatViewSurfaceId('window-main'))).toMatchObject({ chatId: 'chat-c' });
		expect(layout.surface(chatViewSurfaceId('window-files'))).toMatchObject({ chatId: 'chat-a' });
		expect(coordinator.currentWindowId).toBe('window-files');
		expect(prepareChatSurfaceTransfer).not.toHaveBeenCalled();
	});

	it.each(['hidden', 'empty', 'changed', 'missing', 'same', 'mobile'] as const)(
		'falls back to showing the existing Chat for an ineligible %s swap target',
		async (scenario) => {
			const { coordinator, layout } = createHarness();
			await coordinator.showChatInCurrentWindow('chat-a');
			await coordinator.showChatInWindow('chat-b', 'window-files');
			const snapshot = layout.snapshot;
			if (scenario === 'hidden') await coordinator.focusSurface('singleton:files');
			if (scenario === 'empty' || scenario === 'changed') {
				layout.publish(
					layout.revision,
					reduceWorkspaceLayout(layout.snapshot, [
						{
							type: 'set-window-chat',
							windowId: 'window-files',
							chatId: scenario === 'empty' ? null : 'chat-c',
						},
					]),
				);
			}
			if (scenario === 'mobile') await coordinator.enterMobilePresentation();
			const before = layout.snapshot.surfaces;
			const prepareChatSurfaceTransfer = vi.fn();
			coordinator.registerChatSurfaceTransferPort({ prepareChatSurfaceTransfer });
			let target: WorkspaceWindowId = 'window-files';
			if (scenario === 'missing') target = 'window-missing';
			else if (scenario === 'same') target = 'window-main';
			await dropExistingChat(coordinator, snapshot, target);
			expect(layout.snapshot.surfaces).toEqual(before);
			expect(coordinator.focusedChatId).toBe('chat-a');
			expect(prepareChatSurfaceTransfer).not.toHaveBeenCalled();
		},
	);

	it('rolls back both transfers without changing focus when a swap cannot publish', async () => {
		const { coordinator, layout } = createHarness({ failLayoutPublishAt: 3 });
		await coordinator.showChatInCurrentWindow('chat-a');
		await coordinator.showChatInWindow('chat-b', 'window-files');
		coordinator.noteSurfaceFocus(chatViewSurfaceId('window-main'));
		const before = layout.snapshot;
		const revision = layout.revision;
		const focusOwner = coordinator.focusOwner;
		const composerAnchor = coordinator.composerAnchorSurfaceId;
		const publications = [0, 1].map(() => ({ publish: vi.fn(), rollback: vi.fn() }));
		const prepareChatSurfaceTransfer = vi
			.fn()
			.mockReturnValueOnce(publications[0])
			.mockReturnValueOnce(publications[1]);
		coordinator.registerChatSurfaceTransferPort({ prepareChatSurfaceTransfer });
		await expect(dropExistingChat(coordinator, layout.snapshot, 'window-files')).rejects.toThrow();
		expect(layout.snapshot).toBe(before);
		expect(layout.revision).toBe(revision);
		expect(coordinator.focusOwner).toEqual(focusOwner);
		expect(coordinator.composerAnchorSurfaceId).toBe(composerAnchor);
		expect(coordinator.currentWindowId).toBe('window-main');
		expect(prepareChatSurfaceTransfer).toHaveBeenCalledTimes(2);
		for (const publication of publications) {
			expect(publication.publish).toHaveBeenCalledOnce();
			expect(publication.rollback).toHaveBeenCalledOnce();
		}
	});

	it.each(['moved-source', 'changed-target', 'hidden-target'] as const)(
		'replans a queued swap against the latest layout: %s',
		async (scenario) => {
			const { coordinator, layout } = createHarness();
			await coordinator.showChatInCurrentWindow('chat-a');
			const destination = await coordinator.openChatInNewWindow('chat-b', 'window-main', 'right');
			const swapping = dropExistingChat(coordinator, layout.snapshot, destination);
			let mutation: WorkspaceLayoutMutation;
			let expectedWindowId: WorkspaceWindowId = 'window-main';
			let expectedDestinationChatId = 'chat-b';
			switch (scenario) {
				case 'moved-source':
					mutation = {
						type: 'move-chat-to-window',
						sourceWindowId: 'window-main',
						destinationWindowId: 'window-files',
					};
					expectedWindowId = destination;
					expectedDestinationChatId = 'chat-a';
					break;
				case 'changed-target':
					mutation = { type: 'set-window-chat', windowId: destination, chatId: 'chat-c' };
					expectedDestinationChatId = 'chat-c';
					break;
				case 'hidden-target':
					mutation = { type: 'set-fullscreen-window', windowId: 'window-main' };
					break;
			}
			layout.publish(layout.revision, reduceWorkspaceLayout(layout.snapshot, [mutation]));
			await swapping;
			expect(coordinator.focusedChatId).toBe('chat-a');
			expect(coordinator.currentWindowId).toBe(expectedWindowId);
			expect(layout.surface(chatViewSurfaceId(destination))).toMatchObject({
				chatId: expectedDestinationChatId,
			});
			if (scenario === 'moved-source') {
				expect(layout.surface(chatViewSurfaceId('window-files'))).toMatchObject({
					chatId: 'chat-b',
				});
			}
		},
	);

	it.each(['source', 'destination'] as const)(
		'does not swap a %s reserved by a pending close',
		async (reserved) => {
			const confirmation = Promise.withResolvers<boolean>();
			const { coordinator, layout } = createHarness({
				confirmDestructive: () => confirmation.promise,
			});
			await coordinator.showChatInCurrentWindow('chat-a');
			const destination = await coordinator.openChatInNewWindow('chat-b', 'window-main', 'right');
			const reservedWindow = reserved === 'source' ? 'window-main' : destination;
			await coordinator.placeFileSession('reserved-file', {
				type: 'window',
				windowId: reservedWindow,
			});
			await coordinator.focusSurface(chatViewSurfaceId(reservedWindow));
			const prepareChatSurfaceTransfer = vi.fn();
			coordinator.registerChatSurfaceTransferPort({ prepareChatSurfaceTransfer });
			const swapping = dropExistingChat(coordinator, layout.snapshot, destination);
			const closing = coordinator.closeWindow(reservedWindow);
			await expect(swapping).rejects.toThrow('Failed to open view');
			expect(layout.surface(chatViewSurfaceId('window-main'))).toMatchObject({ chatId: 'chat-a' });
			expect(layout.surface(chatViewSurfaceId(destination))).toMatchObject({ chatId: 'chat-b' });
			expect(prepareChatSurfaceTransfer).not.toHaveBeenCalled();
			confirmation.resolve(false);
			await expect(closing).resolves.toBe(false);
		},
	);

	it('replaces Chat in an exact occupied window without changing another presentation', async () => {
		const { coordinator, layout } = createHarness();
		await coordinator.showChatInCurrentWindow('chat-a');
		const destinationWindowId = await coordinator.openChatInNewWindow(
			'chat-b',
			'window-main',
			'right',
		);

		await coordinator.showChatInWindow('chat-c', destinationWindowId);

		expect(layout.surface(chatViewSurfaceId('window-main'))).toMatchObject({ chatId: 'chat-a' });
		expect(layout.surface(chatViewSurfaceId(destinationWindowId))).toMatchObject({
			chatId: 'chat-c',
		});
		expect(
			Object.values(layout.snapshot.surfaces).filter((surface) => surface.type === 'chat'),
		).toHaveLength(2);
		expect(coordinator.currentWindowId).toBe(destinationWindowId);
	});

	it('activates a hidden existing Chat in its owning window before layout observers run', async () => {
		let coordinator: WorkspaceCoordinator | null = null;
		let observeReuse = false;
		let observed:
			| {
					currentWindowId: WorkspaceWindowId;
					focusOwner: WorkspaceCoordinator['focusOwner'];
					composerAnchorSurfaceId: string | null;
			  }
			| undefined;
		const harness = createHarness({
			onLayoutChanged: () => {
				if (!observeReuse || !coordinator) return;
				observed = {
					currentWindowId: coordinator.currentWindowId,
					focusOwner: coordinator.focusOwner,
					composerAnchorSurfaceId: coordinator.composerAnchorSurfaceId,
				};
			},
		});
		coordinator = harness.coordinator;
		const { layout } = harness;
		const mainSurfaceId = chatViewSurfaceId('window-main');
		await coordinator.showChatInCurrentWindow('chat-a');
		const otherWindowId = await coordinator.openChatInNewWindow('chat-b', 'window-main', 'right');
		await coordinator.focusSurface('singleton:git');
		await coordinator.focusSurface(chatViewSurfaceId(otherWindowId));
		observeReuse = true;

		const resolvedSurfaceId = await coordinator.showChatInCurrentWindow('chat-a');

		expect(resolvedSurfaceId).toBe(mainSurfaceId);
		expect(windowTabs(layout.snapshot, 'window-main').activeId).toBe(mainSurfaceId);
		expect(layout.surface(chatViewSurfaceId(otherWindowId))).toMatchObject({ chatId: 'chat-b' });
		expect(observed).toEqual({
			currentWindowId: 'window-main',
			focusOwner: { kind: 'surface', surfaceId: mainSurfaceId },
			composerAnchorSurfaceId: mainSurfaceId,
		});
	});

	it('does not redirect an exact Chat placement when its destination is missing', async () => {
		const { coordinator, layout } = createHarness();
		await coordinator.showChatInCurrentWindow('chat-a');

		await expect(
			coordinator.showChatInWindow('chat-b', 'window-missing' as WorkspaceWindowId),
		).rejects.toThrow();

		expect(layout.surface(chatViewSurfaceId('window-main'))).toMatchObject({ chatId: 'chat-a' });
		expect(windowCountOf(layout.snapshot)).toBe(2);
	});

	it('moves Chat into a Chat-less window and presents its destination identity', async () => {
		const { coordinator, layout } = createHarness();
		await coordinator.showChatInCurrentWindow('chat-a');
		await coordinator.openSingleton('git-history');
		const destinationWindowId = windowIdOfSurface(
			layout.snapshot.desktopRoot,
			'singleton:git-history',
		)!;
		const sourceSurfaceId = chatViewSurfaceId('window-main');
		const destinationSurfaceId = chatViewSurfaceId(destinationWindowId);

		await coordinator.moveTabToWindow(sourceSurfaceId, destinationWindowId, 1);

		expect(layout.surface(sourceSurfaceId)).toBeNull();
		expect(layout.surface(destinationSurfaceId)).toMatchObject({ chatId: 'chat-a' });
		expect(windowTabs(layout.snapshot, destinationWindowId).order).toEqual([
			'singleton:git-history',
			destinationSurfaceId,
		]);
		expect(windowTabs(layout.snapshot, destinationWindowId).activeId).toBe(destinationSurfaceId);
		expect(coordinator.lastFocusedSurfaceId).toBe(destinationSurfaceId);
	});

	it('publishes Chat surface transfers for existing and new destination windows', async () => {
		const { coordinator, layout } = createHarness();
		const publications = [
			{ publish: vi.fn(), rollback: vi.fn() },
			{ publish: vi.fn(), rollback: vi.fn() },
		];
		const prepareChatSurfaceTransfer = vi
			.fn()
			.mockReturnValueOnce(publications[0])
			.mockReturnValueOnce(publications[1]);
		coordinator.registerChatSurfaceTransferPort({ prepareChatSurfaceTransfer });
		await coordinator.showChatInCurrentWindow('chat-a');
		await coordinator.openSingleton('git-history');
		const destinationWindowId = windowIdOfSurface(
			layout.snapshot.desktopRoot,
			'singleton:git-history',
		)!;
		const sourceSurfaceId = chatViewSurfaceId('window-main');
		const destinationSurfaceId = chatViewSurfaceId(destinationWindowId);

		await coordinator.moveTabToWindow(sourceSurfaceId, destinationWindowId);
		await coordinator.moveTabToNewWindow(destinationSurfaceId, destinationWindowId, 'right');

		expect(prepareChatSurfaceTransfer).toHaveBeenCalledTimes(2);
		expect(prepareChatSurfaceTransfer).toHaveBeenNthCalledWith(1, {
			sourceSurfaceId,
			destinationSurfaceId,
			chatId: 'chat-a',
		});
		expect(prepareChatSurfaceTransfer.mock.calls[1]?.[0]).toMatchObject({
			sourceSurfaceId: destinationSurfaceId,
			chatId: 'chat-a',
		});
		expect(prepareChatSurfaceTransfer.mock.calls[1]?.[0].destinationSurfaceId).not.toBe(
			destinationSurfaceId,
		);
		expect(publications[0].publish).toHaveBeenCalledOnce();
		expect(publications[1].publish).toHaveBeenCalledOnce();
		expect(publications[0].rollback).not.toHaveBeenCalled();
		expect(publications[1].rollback).not.toHaveBeenCalled();
	});

	it('moves a loaded Chat beside its active Canvas tab', async () => {
		const { coordinator, layout } = createHarness();
		const publication = { publish: vi.fn(), rollback: vi.fn() };
		const prepareChatSurfaceTransfer = vi.fn(() => publication);
		coordinator.registerChatSurfaceTransferPort({ prepareChatSurfaceTransfer });
		await coordinator.showChatInCurrentWindow('chat-a');
		await coordinator.openSingletonAsTab('chat-canvas', 'window-main');
		const sourceSurfaceId = chatViewSurfaceId('window-main');

		const destinationWindowId = await coordinator.openChatBeside('chat-a', 'window-main', 'right');
		const destinationSurfaceId = chatViewSurfaceId(destinationWindowId);

		expect(destinationWindowId).not.toBe('window-main');
		expect(windowTabs(layout.snapshot, 'window-main').activeId).toBe('singleton:chat-canvas');
		expect(layout.surface(sourceSurfaceId)).toBeNull();
		expect(layout.surface(destinationSurfaceId)).toMatchObject({ chatId: 'chat-a' });
		expect(
			Object.values(layout.snapshot.surfaces).filter(
				(surface) => surface.type === 'chat' && surface.chatId === 'chat-a',
			),
		).toHaveLength(1);
		expect(prepareChatSurfaceTransfer).toHaveBeenCalledWith({
			sourceSurfaceId,
			destinationSurfaceId,
			chatId: 'chat-a',
		});
		expect(publication.publish).toHaveBeenCalledOnce();
		expect(publication.rollback).not.toHaveBeenCalled();
	});

	it('rolls back a Chat surface transfer when layout publication fails', async () => {
		const { coordinator, layout } = createHarness({ failLayoutPublishAt: 3 });
		const publication = { publish: vi.fn(), rollback: vi.fn() };
		const prepareChatSurfaceTransfer = vi.fn(() => publication);
		coordinator.registerChatSurfaceTransferPort({ prepareChatSurfaceTransfer });
		await coordinator.showChatInCurrentWindow('chat-a');
		await coordinator.openSingleton('git-history');
		const destinationWindowId = windowIdOfSurface(
			layout.snapshot.desktopRoot,
			'singleton:git-history',
		)!;

		await expect(
			coordinator.moveTabToWindow(chatViewSurfaceId('window-main'), destinationWindowId),
		).rejects.toThrow('layout publication failed');

		expect(prepareChatSurfaceTransfer).toHaveBeenCalledOnce();
		expect(publication.publish).toHaveBeenCalledOnce();
		expect(publication.rollback).toHaveBeenCalledOnce();
		expect(layout.surface(chatViewSurfaceId('window-main'))).toMatchObject({ chatId: 'chat-a' });
		expect(layout.surface(chatViewSurfaceId(destinationWindowId))).toBeNull();
	});

	it('publishes a collapsing Chat move with the destination already current', async () => {
		let coordinator: WorkspaceCoordinator | null = null;
		let observeMove = false;
		let observed:
			| {
					currentWindowId: WorkspaceWindowId;
					focusOwner: WorkspaceCoordinator['focusOwner'];
					lastFocusedSurfaceId: string;
			  }
			| undefined;
		const harness = createHarness({
			includePortableTabs: false,
			onLayoutChanged: () => {
				if (!observeMove || !coordinator) return;
				observed = {
					currentWindowId: coordinator.currentWindowId,
					focusOwner: coordinator.focusOwner,
					lastFocusedSurfaceId: coordinator.lastFocusedSurfaceId,
				};
			},
		});
		coordinator = harness.coordinator;
		const { layout } = harness;
		await coordinator.showChatInCurrentWindow('chat-a');
		await coordinator.openSingleton('git-history');
		const destinationWindowId = windowIdOfSurface(
			layout.snapshot.desktopRoot,
			'singleton:git-history',
		)!;
		const sourceSurfaceId = chatViewSurfaceId('window-main');
		const destinationSurfaceId = chatViewSurfaceId(destinationWindowId);
		await coordinator.focusSurface(sourceSurfaceId);
		observeMove = true;

		await coordinator.moveTabToWindow(sourceSurfaceId, destinationWindowId);

		expect(observed).toEqual({
			currentWindowId: destinationWindowId,
			focusOwner: { kind: 'surface', surfaceId: destinationSurfaceId },
			lastFocusedSurfaceId: destinationSurfaceId,
		});
		expect(windowCountOf(layout.snapshot)).toBe(2);
	});

	it('replaces and focuses an existing destination Chat presentation', async () => {
		const { coordinator, layout } = createHarness();
		await coordinator.showChatInCurrentWindow('chat-a');
		const destinationWindowId = await coordinator.openChatInNewWindow(
			'chat-b',
			'window-main',
			'right',
		);
		const sourceSurfaceId = chatViewSurfaceId('window-main');
		const destinationSurfaceId = chatViewSurfaceId(destinationWindowId);

		await coordinator.moveTabToWindow(sourceSurfaceId, destinationWindowId);

		expect(layout.surface(sourceSurfaceId)).toBeNull();
		expect(layout.surface(destinationSurfaceId)).toMatchObject({ chatId: 'chat-a' });
		expect(windowTabs(layout.snapshot, destinationWindowId).activeId).toBe(destinationSurfaceId);
		expect(coordinator.lastFocusedSurfaceId).toBe(destinationSurfaceId);
		expect(windowCountOf(layout.snapshot)).toBe(3);
	});

	it('moves Chat directionally instead of copying its source presentation', async () => {
		const { coordinator, layout } = createHarness();
		await coordinator.showChatInCurrentWindow('chat-a');
		const sourceSurfaceId = chatViewSurfaceId('window-main');

		await coordinator.moveTabToNewWindow(sourceSurfaceId, 'window-main', 'right');

		const movedChat = Object.values(layout.snapshot.surfaces).find(
			(surface) => surface.type === 'chat' && surface.chatId === 'chat-a',
		);
		expect(movedChat?.id).not.toBe(sourceSurfaceId);
		expect(layout.surface(sourceSurfaceId)).toBeNull();
		expect(windowCountOf(layout.snapshot)).toBe(3);
		expect(coordinator.lastFocusedSurfaceId).toBe(movedChat?.id);
	});

	it('publishes a new Chat window as current before layout observers run', async () => {
		let coordinator: WorkspaceCoordinator | null = null;
		let observePlacement = false;
		let observed:
			| {
					currentWindowId: WorkspaceWindowId;
					focusOwner: WorkspaceCoordinator['focusOwner'];
					composerAnchorSurfaceId: string | null;
			  }
			| undefined;
		const harness = createHarness({
			onLayoutChanged: () => {
				if (!observePlacement || !coordinator) return;
				observed = {
					currentWindowId: coordinator.currentWindowId,
					focusOwner: coordinator.focusOwner,
					composerAnchorSurfaceId: coordinator.composerAnchorSurfaceId,
				};
			},
		});
		coordinator = harness.coordinator;
		observePlacement = true;

		const destinationWindowId = await coordinator.openChatInNewWindow(
			'chat-a',
			'window-main',
			'right',
		);
		const destinationSurfaceId = chatViewSurfaceId(destinationWindowId);

		expect(observed).toEqual({
			currentWindowId: destinationWindowId,
			focusOwner: { kind: 'surface', surfaceId: destinationSurfaceId },
			composerAnchorSurfaceId: destinationSurfaceId,
		});
	});

	it('reuses an existing Chat for a new-window request', async () => {
		const { coordinator, layout } = createHarness();
		await coordinator.showChatInCurrentWindow('chat-a');
		const beforeWindowCount = windowCountOf(layout.snapshot);

		const destinationWindowId = await coordinator.openChatInNewWindow(
			'chat-a',
			'window-main',
			'right',
		);

		expect(destinationWindowId).toBe('window-main');
		expect(windowCountOf(layout.snapshot)).toBe(beforeWindowCount);
		expect(layout.surface(chatViewSurfaceId('window-main'))).toMatchObject({ chatId: 'chat-a' });
		expect(
			Object.values(layout.snapshot.surfaces).filter(
				(surface) => surface.type === 'chat' && surface.chatId === 'chat-a',
			),
		).toHaveLength(1);
	});

	it('serializes concurrent Chat opens onto one assignment', async () => {
		const { coordinator, layout } = createHarness();

		const [firstWindowId, secondWindowId] = await Promise.all([
			coordinator.openChatInNewWindow('chat-concurrent', 'window-main', 'right'),
			coordinator.openChatInNewWindow('chat-concurrent', 'window-main', 'bottom'),
		]);

		expect(firstWindowId).toBe(secondWindowId);
		expect(windowCountOf(layout.snapshot)).toBe(3);
		expect(
			Object.values(layout.snapshot.surfaces).filter(
				(surface) => surface.type === 'chat' && surface.chatId === 'chat-concurrent',
			),
		).toHaveLength(1);
	});

	it('serializes concurrent show and new-window requests onto one assignment', async () => {
		const { coordinator, layout } = createHarness();

		const [windowId, surfaceId] = await Promise.all([
			coordinator.openChatInNewWindow('chat-concurrent', 'window-main', 'right'),
			coordinator.showChatInCurrentWindow('chat-concurrent'),
		]);

		expect(surfaceId).toBe(chatViewSurfaceId(windowId));
		expect(windowCountOf(layout.snapshot)).toBe(3);
		expect(
			Object.values(layout.snapshot.surfaces).filter(
				(surface) => surface.type === 'chat' && surface.chatId === 'chat-concurrent',
			),
		).toHaveLength(1);
	});

	it('reuses the latest Chat owner when it moves before queued placement', async () => {
		const { coordinator, layout } = createHarness();
		await coordinator.showChatInCurrentWindow('chat-a');

		const opening = coordinator.openChatInNewWindow('chat-a', 'window-main', 'right');
		layout.publish(
			layout.revision,
			reduceWorkspaceLayout(layout.snapshot, [
				{
					type: 'move-chat-to-window',
					sourceWindowId: 'window-main',
					destinationWindowId: 'window-files',
				},
			]),
		);

		await expect(opening).resolves.toBe('window-files');
		expect(windowCountOf(layout.snapshot)).toBe(2);
		expect(layout.surface(chatViewSurfaceId('window-main'))).toBeNull();
		expect(layout.surface(chatViewSurfaceId('window-files'))).toMatchObject({ chatId: 'chat-a' });
	});

	it('rejects reuse when the committed Chat owner becomes reserved before placement', async () => {
		const confirmation = Promise.withResolvers<boolean>();
		const confirmDestructive = vi.fn(() => confirmation.promise);
		const { coordinator, layout } = createHarness({ confirmDestructive });
		await coordinator.showChatInCurrentWindow('chat-a');
		const otherWindowId = await coordinator.openChatInNewWindow('chat-b', 'window-main', 'right');
		await coordinator.placeFileSession('reserved-file', {
			type: 'window',
			windowId: 'window-main',
		});

		const placement = coordinator.showChatInWindow('chat-a', otherWindowId);
		const closing = coordinator.closeWindow('window-main');
		expect(confirmDestructive).toHaveBeenCalledWith('reserved-file', 'close');

		await expect(placement).rejects.toMatchObject({ message: 'Failed to open view' });
		expect(layout.surface(chatViewSurfaceId('window-main'))).toMatchObject({ chatId: 'chat-a' });
		expect(layout.surface(chatViewSurfaceId(otherWindowId))).toMatchObject({ chatId: 'chat-b' });
		confirmation.resolve(false);
		await expect(closing).resolves.toBe(false);
	});

	it.each(['center', 'left'] as const)(
		'reports a failed run drop without moving focus while a pending close reserves its window (%s)',
		async (zone) => {
			const confirmation = Promise.withResolvers<boolean>();
			const { workspace: workflows } = workflowWorkspaceHarness();
			const { coordinator, layout } = createHarness({
				confirmDestructive: () => confirmation.promise,
				workflows,
			});
			try {
				const run = workflowRunSurface('run-a');
				await coordinator.openWorkflowSurface(run, 'window-files');
				await coordinator.placeFileSession('reserved-file', {
					type: 'window',
					windowId: 'window-files',
				});
				await coordinator.focusSurface(run.id);
				await coordinator.focusSurface(chatViewSurfaceId('window-main'));
				const before = layout.snapshot;
				const focusOwner = coordinator.focusOwner;
				const lastFocusedSurfaceId = coordinator.lastFocusedSurfaceId;
				expect(windowTabs(before, 'window-files').activeId).toBe(run.id);

				const dropping = coordinator.dropSidebarConversation({
					snapshot: before,
					target: { kind: 'run', runId: 'run-a' },
					windowId: 'window-main',
					zone,
					swapEnabled: true,
				});
				const closing = coordinator.closeWindow('window-files');

				await expect(dropping).rejects.toMatchObject({ message: 'Failed to open view' });
				confirmation.resolve(false);
				await expect(closing).resolves.toBe(false);
				expect(layout.snapshot).toBe(before);
				expect(windowIdOfSurface(layout.snapshot.desktopRoot, run.id)).toBe('window-files');
				expect(coordinator.focusOwner).toEqual(focusOwner);
				expect(coordinator.lastFocusedSurfaceId).toBe(lastFocusedSurfaceId);
				expect(coordinator.currentWindowId).toBe('window-main');
			} finally {
				workflows.destroy();
			}
		},
	);

	it('reuses an existing Chat despite fullscreen new-window admission', async () => {
		const { coordinator, layout } = createHarness();
		await coordinator.showChatInCurrentWindow('chat-a');
		await coordinator.enterWindowFullscreen('window-files');

		const destinationWindowId = await coordinator.openChatInNewWindow(
			'chat-a',
			'window-files',
			'right',
		);

		expect(destinationWindowId).toBe('window-main');
		expect(layout.snapshot.fullscreenWindowId).toBeNull();
		expect(windowCountOf(layout.snapshot)).toBe(2);
	});

	it('uses the planner-resolved Chat destination on mobile without adding a window', async () => {
		const { coordinator, layout } = createHarness();
		await coordinator.enterMobilePresentation();

		const destinationWindowId = await coordinator.openChatInNewWindow('chat-mobile');

		expect(destinationWindowId).toBe('window-main');
		expect(windowCountOf(layout.snapshot)).toBe(2);
		expect(layout.snapshot.mobileActiveSurfaceId).toBe(chatViewSurfaceId('window-main'));
		expect(layout.surface(chatViewSurfaceId('window-main'))).toMatchObject({
			chatId: 'chat-mobile',
		});
	});

	it('does not add a desktop window when Chat placement queues behind mobile entry', async () => {
		const { coordinator, layout } = createHarness();

		const enterMobile = coordinator.enterMobilePresentation();
		const placement = coordinator.openChatInNewWindow('chat-mobile', 'window-main', 'right');
		const [, destinationWindowId] = await Promise.all([enterMobile, placement]);

		expect(destinationWindowId).toBe('window-main');
		expect(coordinator.isMobile).toBe(true);
		expect(windowCountOf(layout.snapshot)).toBe(2);
		expect(layout.snapshot.mobileActiveSurfaceId).toBe(chatViewSurfaceId('window-main'));
		expect(layout.surface(chatViewSurfaceId('window-main'))).toMatchObject({
			chatId: 'chat-mobile',
		});
	});

	it('reuses the owning desktop Chat tab across mobile entry and return', async () => {
		const { coordinator, layout } = createHarness();
		await coordinator.showChatInCurrentWindow('chat-a');
		const otherWindowId = await coordinator.openChatInNewWindow('chat-b', 'window-main', 'right');
		await coordinator.enterWindowFullscreen(otherWindowId);
		await coordinator.enterMobilePresentation();

		const destinationWindowId = await coordinator.openChatInNewWindow('chat-a');

		expect(destinationWindowId).toBe('window-main');
		expect(layout.snapshot.fullscreenWindowId).toBeNull();
		expect(layout.snapshot.mobileActiveSurfaceId).toBe(chatViewSurfaceId('window-main'));
		expect(windowTabs(layout.snapshot, 'window-main').activeId).toBe(
			chatViewSurfaceId('window-main'),
		);

		await coordinator.exitMobilePresentation();
		expect(coordinator.currentWindowId).toBe('window-main');
		expect(windowTabs(layout.snapshot, 'window-main').activeId).toBe(
			chatViewSurfaceId('window-main'),
		);
	});

	it('keeps a sole-tab directional Chat move as a no-op', async () => {
		const { coordinator, layout } = createHarness({ includePortableTabs: false });
		await coordinator.showChatInCurrentWindow('chat-a');
		const before = layout.snapshot;

		await coordinator.moveTabToNewWindow(chatViewSurfaceId('window-main'), 'window-main', 'right');

		expect(layout.snapshot).toBe(before);
		expect(windowCountOf(layout.snapshot)).toBe(2);
	});

	it('blocks closing the window that owns the final Chat view', async () => {
		const { coordinator, layout } = createHarness();
		await coordinator.openSingleton('git-history');

		expect(coordinator.isWindowCloseBlocked('window-main')).toBe(true);
		await expect(coordinator.closeWindow('window-main')).resolves.toBe(false);
		expect(layout.surface(chatViewSurfaceId('window-main'))).not.toBeNull();
		expect(windowCountOf(layout.snapshot)).toBe(3);
	});

	it('reconciles a hidden terminal that exits while another window is fullscreen', async () => {
		const { coordinator, layout, terminals } = createHarness();
		await coordinator.openSingleton('git-history');
		const historyWindowId = windowIdOfSurface(
			layout.snapshot.desktopRoot,
			'singleton:git-history',
		)!;
		const terminalId = 'terminal-fullscreen-race';
		terminals.sessions[terminalId] = {
			metadata: terminalMetadata(terminalId),
			attachmentState: 'attached',
		};
		await coordinator.openTerminalSession(terminalId, historyWindowId);
		await coordinator.enterWindowFullscreen('window-main');
		await coordinator.handleTerminalSessionTerminated(terminalId);

		expect(layout.surface(terminalSurfaceId(terminalId))).toBeNull();
		expect(layout.snapshot.unplacedTerminalIds).not.toContain(terminalId);
		expect(windowCountOf(layout.snapshot)).toBe(3);
	});

	it('falls back from a closed last-focused window', async () => {
		const { coordinator, layout } = createHarness();
		await coordinator.openSingleton('git-history');
		const historyWindowId = windowIdOfSurface(
			layout.snapshot.desktopRoot,
			'singleton:git-history',
		)!;
		expect(coordinator.lastFocusedWindowId).toBe(historyWindowId);

		await coordinator.closeSurface('singleton:git-history');

		expect(coordinator.lastFocusedWindowId).toBe('window-main');
	});

	it('preserves current-window and composer ownership when an inactive window tab closes', async () => {
		const { coordinator, layout } = createHarness();
		await coordinator.openSingleton('git-history');
		const historyWindowId = windowIdOfSurface(
			layout.snapshot.desktopRoot,
			'singleton:git-history',
		)!;
		await coordinator.openSingletonAsTab('files', historyWindowId);
		await coordinator.focusChat();
		const ownerBefore = coordinator.focusOwner;
		const composerAnchorBefore = coordinator.composerAnchorSurfaceId;

		await expect(coordinator.closeSurface('singleton:files')).resolves.toBe(true);

		expect(coordinator.currentWindowId).toBe('window-main');
		expect(coordinator.lastFocusedSurfaceId).toBe(CANONICAL_CHAT_SURFACE_ID);
		expect(coordinator.focusOwner).toEqual(ownerBefore);
		expect(coordinator.composerAnchorSurfaceId).toBe(composerAnchorBefore);
		expect(windowTabs(layout.snapshot, historyWindowId).activeId).toBe('singleton:git-history');
	});

	it.each(['files', 'terminal'] as const)(
		'adopts uncovered chat surface as composer anchor and requests composer focus when closing covering %s tab',
		async (kind) => {
			const { coordinator, layout, appShell, terminals } = createHarness();
			const windowBId = await coordinator.openChatInNewWindow('chat-b', 'window-main');
			const surfaceB = chatViewSurfaceId(windowBId);
			coordinator.noteSurfaceFocus(CANONICAL_CHAT_SURFACE_ID);
			const anchorA = coordinator.composerAnchorSurfaceId;
			expect(anchorA).toBeTruthy();
			expect(anchorA).not.toBe(surfaceB);

			let coveringSurfaceId: string;
			if (kind === 'files') {
				coveringSurfaceId = 'singleton:files';
				layout.publish(
					layout.revision,
					reduceWorkspaceLayout(layout.snapshot, [
						{ type: 'move-tab', surfaceId: 'singleton:files', destinationWindowId: windowBId },
						{ type: 'activate-window-tab', windowId: windowBId, surfaceId: coveringSurfaceId },
					]),
				);
			} else {
				const terminalId = 'terminal-covering-b';
				terminals.sessions[terminalId] = {
					metadata: terminalMetadata(terminalId),
					attachmentState: 'attached',
				};
				coveringSurfaceId = terminalSurfaceId(terminalId);
				layout.publish(
					layout.revision,
					reduceWorkspaceLayout(layout.snapshot, [
						{
							type: 'register-surface',
							surface: {
								id: coveringSurfaceId,
								type: 'terminal',
								terminalId,
							},
							windowId: windowBId,
						},
						{ type: 'activate-window-tab', windowId: windowBId, surfaceId: coveringSurfaceId },
					]),
				);
			}

			coordinator.noteSurfaceFocus(coveringSurfaceId);
			expect(coordinator.composerAnchorSurfaceId).toBe(anchorA);
			expect(windowTabs(layout.snapshot, windowBId).activeId).toBe(coveringSurfaceId);
			appShell.requestComposerFocus.mockClear();

			await expect(coordinator.closeSurface(coveringSurfaceId)).resolves.toBe(true);
			await tick();

			expect(coordinator.composerAnchorSurfaceId).toBe(surfaceB);
			expect(appShell.requestComposerFocus).toHaveBeenCalled();
		},
	);

	it('rechecks focus ownership after pending dirty file close preparation so Chat A focus is not stolen', async () => {
		const gate = Promise.withResolvers<boolean>();
		const { coordinator, layout } = createHarness({
			confirmDestructive: () => gate.promise,
		});
		const windowBId = await coordinator.openChatInNewWindow('chat-b', 'window-main');
		await coordinator.placeFileSession('dirty-b', { type: 'window', windowId: windowBId });
		const dirtyFileId = fileSurfaceId('dirty-b');
		expect(windowTabs(layout.snapshot, windowBId).activeId).toBe(dirtyFileId);

		coordinator.noteSurfaceFocus(CANONICAL_CHAT_SURFACE_ID);
		coordinator.noteSurfaceFocus(dirtyFileId);
		expect(coordinator.composerAnchorSurfaceId).toBe(CANONICAL_CHAT_SURFACE_ID);

		const closing = coordinator.closeSurface(dirtyFileId);
		await Promise.resolve();
		await Promise.resolve();
		await Promise.resolve();

		await coordinator.activateWindow('window-main');
		await coordinator.focusSurface(CANONICAL_CHAT_SURFACE_ID);
		coordinator.noteSurfaceFocus(CANONICAL_CHAT_SURFACE_ID);
		expect(coordinator.focusOwner).toEqual({ kind: 'surface', surfaceId: CANONICAL_CHAT_SURFACE_ID });

		gate.resolve(true);
		await expect(closing).resolves.toBe(true);
		await tick();

		expect(coordinator.composerAnchorSurfaceId).toBe(CANONICAL_CHAT_SURFACE_ID);
		expect(coordinator.currentWindowId).toBe('window-main');
	});

	it('keeps composer anchor on Window B when closing standalone Files window fallback in 3-window layout', async () => {
		const { coordinator, layout } = createHarness();
		const windowBId = await coordinator.openChatInNewWindow('chat-b', 'window-main');
		const surfaceB = chatViewSurfaceId(windowBId);
		const filesWindowId = windowIdOfSurface(layout.snapshot.desktopRoot, 'singleton:files');
		expect(filesWindowId).toBeTruthy();
		expect(windowBId).not.toBe(filesWindowId);
		expect(windowBId).not.toBe('window-main');

		coordinator.noteSurfaceFocus(surfaceB);
		expect(coordinator.composerAnchorSurfaceId).toBe(surfaceB);
		coordinator.noteSurfaceFocus('singleton:files');
		expect(coordinator.focusOwner).toEqual({ kind: 'surface', surfaceId: 'singleton:files' });
		expect(coordinator.composerAnchorSurfaceId).toBe(surfaceB);

		await expect(coordinator.closeSurface('singleton:files')).resolves.toBe(true);
		await tick();

		expect(coordinator.composerAnchorSurfaceId).toBe(surfaceB);
		expect(coordinator.composerAnchorSurfaceId).not.toBe(CANONICAL_CHAT_SURFACE_ID);
	});

	it.each(['window-a', 'window-c'] as const)(
		'does not steal anchor or window back from %s when focus moves during deferred file disposal',
		async (targetKind) => {
			const destroyGate = Promise.withResolvers<void>();
			const destroyStarted = Promise.withResolvers<void>();
			const { coordinator, layout, files } = createHarness();
			files.destroy.mockImplementation(async () => {
				destroyStarted.resolve();
				await destroyGate.promise;
			});

			const windowBId = await coordinator.openChatInNewWindow('chat-b', 'window-main');
			const windowCId = await coordinator.openChatInNewWindow('chat-c', 'window-main', 'bottom');
			await coordinator.placeFileSession('closing-file', {
				type: 'window',
				windowId: windowBId,
			});
			const closingFileId = fileSurfaceId('closing-file');
			const surfaceB = chatViewSurfaceId(windowBId);
			expect(windowTabs(layout.snapshot, windowBId).order).toContain(surfaceB);
			layout.publish(
				layout.revision,
				reduceWorkspaceLayout(layout.snapshot, [
					{ type: 'activate-window-tab', windowId: windowBId, surfaceId: surfaceB },
				]),
			);
			coordinator.noteSurfaceFocus(surfaceB);
			expect(coordinator.composerAnchorSurfaceId).toBe(surfaceB);

			layout.publish(
				layout.revision,
				reduceWorkspaceLayout(layout.snapshot, [
					{ type: 'activate-window-tab', windowId: windowBId, surfaceId: closingFileId },
				]),
			);
			expect(windowTabs(layout.snapshot, windowBId).activeId).toBe(closingFileId);
			coordinator.noteSurfaceFocus(closingFileId);
			expect(coordinator.composerAnchorSurfaceId).toBe(surfaceB);

			const closing = coordinator.closeSurface(closingFileId);
			await destroyStarted.promise;
			expect(files.destroy).toHaveBeenCalledTimes(1);

			const targetSurface =
				targetKind === 'window-a'
					? CANONICAL_CHAT_SURFACE_ID
					: windowTabs(layout.snapshot, windowCId).activeId;
			const targetWindow = targetKind === 'window-a' ? 'window-main' : windowCId;
			await coordinator.focusSurface(targetSurface);
			coordinator.noteSurfaceFocus(targetSurface);
			expect(coordinator.composerAnchorSurfaceId).toBe(targetSurface);
			expect(coordinator.currentWindowId).toBe(targetWindow);

			destroyGate.resolve();
			await expect(closing).resolves.toBe(true);
			await tick();
			await new Promise((resolve) => setTimeout(resolve, 0));

			expect(coordinator.composerAnchorSurfaceId).toBe(targetSurface);
			expect(coordinator.currentWindowId).toBe(targetWindow);
		},
	);

	it('closeWindow publishes fallback composer anchor atomically while file disposal is still pending', async () => {
		const destroyGate = Promise.withResolvers<void>();
		const destroyStarted = Promise.withResolvers<void>();
		const { coordinator, layout, files } = createHarness();
		files.destroy.mockImplementation(async () => {
			destroyStarted.resolve();
			await destroyGate.promise;
		});

		const windowBId = await coordinator.openChatInNewWindow('chat-b', 'window-main');
		const surfaceB = chatViewSurfaceId(windowBId);
		layout.publish(
			layout.revision,
			reduceWorkspaceLayout(layout.snapshot, [
				{ type: 'activate-window-tab', windowId: windowBId, surfaceId: surfaceB },
			]),
		);

		const windowCId = await coordinator.openChatInNewWindow('chat-c', 'window-main', 'bottom');
		await coordinator.placeFileSession('file-in-c', { type: 'window', windowId: windowCId });
		const fileInC = fileSurfaceId('file-in-c');
		layout.publish(
			layout.revision,
			reduceWorkspaceLayout(layout.snapshot, [
				{ type: 'activate-window-tab', windowId: windowCId, surfaceId: fileInC },
			]),
		);

		coordinator.noteSurfaceFocus(surfaceB);
		expect(coordinator.composerAnchorSurfaceId).toBe(surfaceB);
		expect(collectWindowNodes(layout.snapshot.desktopRoot)[0]?.id).toBe('window-main');
		expect(windowNodeById(layout.snapshot.desktopRoot, 'window-main')?.tabs.activeId).toBe(
			CANONICAL_CHAT_SURFACE_ID,
		);

		const closing = coordinator.closeWindow(windowCId);
		await destroyStarted.promise;
		expect(files.destroy).toHaveBeenCalled();
		expect(coordinator.composerAnchorSurfaceId).toBe(CANONICAL_CHAT_SURFACE_ID);

		destroyGate.resolve();
		await expect(closing).resolves.toBe(true);
		expect(coordinator.composerAnchorSurfaceId).toBe(CANONICAL_CHAT_SURFACE_ID);
	});

	it('cancels workspace drag before fullscreen and preserves topology on publication failure', async () => {
		const successful = createHarness();
		const cancel = vi.spyOn(successful.workspaceInteractionGate, 'cancelBeforeInertTransition');
		await successful.coordinator.openSingleton('git-history');
		const historyWindowId = windowIdOfSurface(
			successful.layout.snapshot.desktopRoot,
			'singleton:git-history',
		)!;
		await successful.coordinator.enterWindowFullscreen(historyWindowId);
		expect(cancel).toHaveBeenCalled();
		expect(successful.coordinator.isChatPresented).toBe(false);

		const failed = createHarness({ failLayoutPublishAt: 1 });
		await expect(failed.coordinator.enterWindowFullscreen('window-main')).rejects.toThrow(
			'layout publication failed',
		);
		expect(failed.layout.snapshot.fullscreenWindowId).toBeNull();
		expect(failed.coordinator.isChatPresented).toBe(true);
	});

	it('lets the first of two concurrent close requests own the topology', async () => {
		const { coordinator, layout } = createHarness();
		await coordinator.openSingleton('git-history');
		const historyWindowId = windowIdOfSurface(
			layout.snapshot.desktopRoot,
			'singleton:git-history',
		)!;

		const [first, second] = await Promise.all([
			coordinator.closeWindow(historyWindowId),
			coordinator.closeWindow('window-main'),
		]);

		expect([first, second].filter(Boolean)).toHaveLength(1);
		expect(windowCountOf(layout.snapshot)).toBe(2);
	});

	it('places files in the mobile-only presentation regardless of a desktop target', async () => {
		const { coordinator, layout } = createHarness();
		await coordinator.enterMobilePresentation();

		await coordinator.placeFileSession('mobile-file', { type: 'window', windowId: 'window-main' });

		const surfaceId = fileSurfaceId('mobile-file');
		expect(layout.snapshot.mobileActiveSurfaceId).toBe(surfaceId);
		expect(layout.snapshot.mobileOnlySurfaceIds).toContain(surfaceId);
		expect(layout.snapshot.dialogFileSurfaceId).toBeNull();
		expect(windowIdOfSurface(layout.snapshot.desktopRoot, surfaceId)).toBeNull();
	});

	it('destroys a mobile file session and returns to Chat when it is closed', async () => {
		const confirmDestructive = vi.fn(async () => true);
		const { coordinator, files, fileCloseReleases, layout, appShell } = createHarness({
			confirmDestructive,
		});
		await coordinator.enterMobilePresentation();
		await coordinator.placeFileSession('mobile-file');
		const surfaceId = fileSurfaceId('mobile-file');
		appShell.requestComposerFocus.mockClear();

		await expect(coordinator.closeSurface(surfaceId)).resolves.toBe(true);

		expect(confirmDestructive).toHaveBeenCalledWith('mobile-file', 'close');
		expect(files.destroy).toHaveBeenCalledWith('mobile-file');
		expect(layout.surface(surfaceId)).toBeNull();
		expect(layout.snapshot.mobileOnlySurfaceIds).not.toContain(surfaceId);
		expect(layout.snapshot.mobileActiveSurfaceId).toBe(CANONICAL_CHAT_SURFACE_ID);
		expect(coordinator.lastFocusedSurfaceId).toBe(CANONICAL_CHAT_SURFACE_ID);
		expect(appShell.requestComposerFocus).toHaveBeenCalledOnce();
		expect(fileCloseReleases).toHaveLength(1);
		expect(fileCloseReleases[0]).toHaveBeenCalledOnce();
	});

	it('releases file close admission when layout publication fails', async () => {
		const { coordinator, files, fileCloseReleases, layout } = createHarness({
			failLayoutPublishAt: 2,
		});
		await coordinator.placeFileSession('publication-failure', {
			type: 'window',
			windowId: 'window-main',
		});
		const surfaceId = fileSurfaceId('publication-failure');

		await expect(coordinator.closeSurface(surfaceId)).resolves.toBe(true);

		expect(layout.surface(surfaceId)).toBeNull();
		expect(files.destroy).toHaveBeenCalledWith('publication-failure');
		expect(fileCloseReleases).toHaveLength(1);
		expect(fileCloseReleases[0]).toHaveBeenCalledOnce();
	});

	it('keeps a dirty mobile file visible when destructive Close is cancelled', async () => {
		const confirmDestructive = vi.fn(async () => false);
		const { coordinator, files, layout } = createHarness({ confirmDestructive });
		await coordinator.enterMobilePresentation();
		await coordinator.placeFileSession('mobile-file');
		const surfaceId = fileSurfaceId('mobile-file');

		await expect(coordinator.closeSurface(surfaceId)).resolves.toBe(false);

		expect(confirmDestructive).toHaveBeenCalledWith('mobile-file', 'close');
		expect(files.destroy).not.toHaveBeenCalled();
		expect(layout.surface(surfaceId)).not.toBeNull();
		expect(layout.snapshot.mobileOnlySurfaceIds).toContain(surfaceId);
		expect(layout.snapshot.mobileActiveSurfaceId).toBe(surfaceId);
	});

	it('restores the dialog return surface when a file dialog closes', async () => {
		const { coordinator, appShell, layout } = createHarness();
		await coordinator.placeFileSession('inactive-dialog', {
			type: 'dialog',
		});
		const surfaceId = fileSurfaceId('inactive-dialog');
		expect(coordinator.focusOwner).toEqual({
			kind: 'surface',
			surfaceId: CANONICAL_CHAT_SURFACE_ID,
		});
		expect(coordinator.lastFocusedSurfaceId).toBe(surfaceId);
		appShell.requestComposerFocus.mockClear();

		await expect(coordinator.closeSurface(surfaceId)).resolves.toBe(true);

		expect(layout.snapshot.dialogFileSurfaceId).toBeNull();
		expect(layout.surface(surfaceId)).toBeNull();
		expect(coordinator.lastFocusedSurfaceId).toBe(CANONICAL_CHAT_SURFACE_ID);
		expect(coordinator.focusOwner).toEqual({
			kind: 'surface',
			surfaceId: CANONICAL_CHAT_SURFACE_ID,
		});
		expect(appShell.requestComposerFocus).toHaveBeenCalledOnce();
	});

	it('serializes dialog replacements without stacking and revalidates each occupant', async () => {
		const firstConfirmation = Promise.withResolvers<boolean>();
		const secondConfirmation = Promise.withResolvers<boolean>();
		const confirmations = [firstConfirmation, secondConfirmation];
		const confirmDestructive = vi.fn(() => confirmations.shift()!.promise);
		const { coordinator, files, layout } = createHarness({ confirmDestructive });
		await coordinator.placeFileSession('one', { type: 'dialog' });

		const second = coordinator.placeFileSession('two', { type: 'dialog' });
		const third = coordinator.placeFileSession('three', { type: 'dialog' });
		await vi.waitFor(() => expect(confirmDestructive).toHaveBeenCalledTimes(1));
		firstConfirmation.resolve(true);
		await vi.waitFor(() => expect(confirmDestructive).toHaveBeenCalledTimes(2));
		secondConfirmation.resolve(true);

		await expect(second).resolves.toBe('placed');
		await expect(third).resolves.toBe('placed');
		expect(layout.snapshot.dialogFileSurfaceId).toBe(fileSurfaceId('three'));
		expect(files.destroy).toHaveBeenNthCalledWith(1, 'one');
		expect(files.destroy).toHaveBeenNthCalledWith(2, 'two');
	});

	it('cancels a pending dialog replacement when responsive presentation changes', async () => {
		const confirmation = Promise.withResolvers<boolean>();
		const confirmDestructive = vi.fn(() => confirmation.promise);
		const { coordinator, layout, appShell } = createHarness({ confirmDestructive });
		await coordinator.placeFileSession('one', { type: 'dialog' });
		const replacement = coordinator.placeFileSession('two', { type: 'dialog' });
		await vi.waitFor(() => expect(confirmDestructive).toHaveBeenCalledOnce());

		appShell.isMobile = true;
		await coordinator.enterMobilePresentation();
		confirmation.resolve(true);

		await expect(replacement).resolves.toBe('cancelled');
		expect(layout.snapshot.dialogFileSurfaceId).toBe(fileSurfaceId('one'));
		expect(layout.snapshot.mobileActiveSurfaceId).toBe(fileSurfaceId('one'));
		expect(layout.surface(fileSurfaceId('two'))).toBeNull();
	});

	it('rejects moving a dialog file into a window that closed before publication', async () => {
		const { coordinator, layout } = createHarness();
		await coordinator.placeFileSession('dialog-stale-window', { type: 'dialog' });
		await coordinator.openSingleton('git-history');
		const historyWindowId = windowIdOfSurface(
			layout.snapshot.desktopRoot,
			'singleton:git-history',
		)!;

		const closing = coordinator.closeSurface('singleton:git-history');
		const moving = coordinator.moveDialogFileToWindow(historyWindowId);
		await closing;

		await expect(moving).rejects.toThrow('destination window is no longer available');
		expect(layout.snapshot.dialogFileSurfaceId).toBe(fileSurfaceId('dialog-stale-window'));
	});

	it('closes a running terminal tab without terminating its session and can reopen it', async () => {
		const { coordinator, layout, terminals } = createHarness();
		const terminalId = 'terminal-unplaced';
		terminals.sessions[terminalId] = {
			metadata: terminalMetadata(terminalId),
			attachmentState: 'attached',
		};
		await coordinator.openTerminalSession(terminalId, 'window-main');
		const surfaceId = terminalSurfaceId(terminalId);

		await expect(coordinator.closeSurface(surfaceId)).resolves.toBe(true);

		expect(coordinator.closeGuardRequest).toBeNull();
		expect(terminals.requestTermination).not.toHaveBeenCalled();
		expect(terminals.disposeTerminatedSession).not.toHaveBeenCalled();
		expect(terminals.sessions[terminalId]).toBeTruthy();
		expect(layout.surface(surfaceId)).toBeNull();
		expect(layout.snapshot.unplacedTerminalIds).toContain(terminalId);
		await coordinator.reconcileTerminals([terminalId], { deriveLauncher: false });
		expect(layout.surface(surfaceId)).toBeNull();
		expect(layout.snapshot.unplacedTerminalIds).toContain(terminalId);

		await coordinator.openSingleton('git-history');
		const historyWindowId = windowIdOfSurface(
			layout.snapshot.desktopRoot,
			'singleton:git-history',
		)!;
		await coordinator.openTerminalSession(terminalId, historyWindowId);
		expect(windowTabs(layout.snapshot, historyWindowId).order).toContain(surfaceId);
		expect(layout.snapshot.unplacedTerminalIds).not.toContain(terminalId);
	});

	describe('returning to a terminal on mobile', () => {
		const remoteProject = (projectPath: string): ProjectTarget => ({
			kind: 'chat',
			executorId: 'remote',
			chatId: projectPath,
			projectPath,
		});

		function availableProjects(ready: Promise<void> = Promise.resolve()) {
			return {
				retain: vi.fn((target: ProjectTarget) => ({
					snapshot: { kind: 'available' as const, effectiveProjectKey: target.projectPath },
					resolve: () => ready,
					release: vi.fn(),
				})),
			} satisfies ProjectResolver;
		}

		async function mobileHarness(options: Parameters<typeof createHarness>[0] = {}) {
			const harness = createHarness(options);
			const { coordinator, terminals } = harness;
			terminals.executorIdFor.mockImplementation((id) =>
				id.startsWith('remote') ? 'remote' : 'local',
			);
			const add = (
				id: string,
				displaySequence: number,
				processStatus: TerminalMetadata['processStatus'] = 'running',
			) => {
				terminals.sessions[id] = {
					metadata: { ...terminalMetadata(id), displaySequence, processStatus },
					attachmentState: 'detached',
				};
			};
			await coordinator.enterMobilePresentation();
			return { ...harness, add };
		}

		it('returns to the terminal used last instead of the newest one', async () => {
			const { coordinator, layout, add } = await mobileHarness();
			add('local-1', 1);
			add('local-2', 2);
			await coordinator.openTerminalSession('local-2', 'window-main');
			await coordinator.openTerminalSession('local-1', 'window-main');
			await coordinator.focusChat();

			await coordinator.focusMostRecentTerminalOrCreate();

			expect(layout.snapshot.mobileActiveSurfaceId).toBe(terminalSurfaceId('local-1'));
		});

		it('returns to the previous terminal after the last used one is removed', async () => {
			const { coordinator, layout, terminals, add } = await mobileHarness();
			add('local-1', 1);
			add('local-2', 2);
			add('local-3', 3);
			await coordinator.openTerminalSession('local-1', 'window-main');
			await coordinator.openTerminalSession('local-2', 'window-main');
			await coordinator.focusChat();
			delete terminals.sessions['local-2'];
			await coordinator.reconcileTerminals(['local-1', 'local-3'], { deriveLauncher: false });

			await coordinator.focusMostRecentTerminalOrCreate();

			expect(layout.snapshot.mobileActiveSurfaceId).toBe(terminalSurfaceId('local-1'));
		});

		it('finds a terminal started elsewhere before creating one', async () => {
			const { coordinator, layout, terminals, add } = await mobileHarness({
				currentProjectTarget: remoteProject('/work/a'),
			});
			terminals.executorInventories['remote'] = { status: 'ready', error: null };
			terminals.list.mockImplementationOnce(async () => add('remote-1', 1));

			await coordinator.focusCurrentProjectTerminalOrCreate();

			expect(terminals.list).toHaveBeenCalledExactlyOnceWith('remote');
			expect(terminals.create).not.toHaveBeenCalled();
			expect(layout.snapshot.mobileActiveSurfaceId).toBe(terminalSurfaceId('remote-1'));
		});

		it('keeps the project of the chat when the selection changes while listing', async () => {
			const listed = Promise.withResolvers<void>();
			const options: { currentProjectTarget: ProjectTarget; projectResolution: ProjectResolver } = {
				currentProjectTarget: remoteProject('/work/a'),
				projectResolution: availableProjects(),
			};
			const { coordinator, terminals } = await mobileHarness(options);
			terminals.list.mockImplementationOnce(() => listed.promise);

			const opening = coordinator.focusCurrentProjectTerminalOrCreate();
			await vi.waitFor(() => expect(terminals.list).toHaveBeenCalledOnce());
			options.currentProjectTarget = remoteProject('/work/b');
			listed.resolve();
			await opening;

			expect(terminals.create).toHaveBeenCalledExactlyOnceWith(
				'/work/a',
				expect.any(String),
				'remote',
			);
		});

		it('prefers a running terminal on the executor of the chat', async () => {
			const { coordinator, layout, terminals, add } = await mobileHarness({
				currentProjectTarget: remoteProject('/work/a'),
			});
			add('remote-1', 1);
			add('remote-2', 2, 'exited');
			add('local-1', 3);
			await coordinator.openTerminalSession('local-1', 'window-main');
			await coordinator.focusChat();

			await coordinator.focusCurrentProjectTerminalOrCreate();

			expect(layout.snapshot.mobileActiveSurfaceId).toBe(terminalSurfaceId('remote-1'));
			expect(terminals.create).not.toHaveBeenCalled();
		});

		it('creates in the project of the chat when only other or exited terminals exist', async () => {
			const { coordinator, layout, terminals, add } = await mobileHarness({
				currentProjectTarget: remoteProject('/work/a'),
				projectResolution: availableProjects(),
			});
			add('remote-1', 1, 'exited');
			add('local-1', 2);

			await coordinator.focusCurrentProjectTerminalOrCreate();

			expect(terminals.create).toHaveBeenCalledExactlyOnceWith(
				'/work/a',
				expect.any(String),
				'remote',
			);
			expect(layout.snapshot.mobileActiveSurfaceId).toBe(terminalSurfaceId('terminal-1'));
		});

		it('keeps the project of each chat when the selection changes during creation', async () => {
			const ready = Promise.withResolvers<void>();
			const options: { currentProjectTarget: ProjectTarget; projectResolution: ProjectResolver } = {
				currentProjectTarget: remoteProject('/work/a'),
				projectResolution: availableProjects(ready.promise),
			};
			const { coordinator, terminals } = await mobileHarness(options);

			const first = coordinator.focusCurrentProjectTerminalOrCreate();
			const repeated = coordinator.focusCurrentProjectTerminalOrCreate();
			options.currentProjectTarget = remoteProject('/work/b');
			const second = coordinator.focusCurrentProjectTerminalOrCreate();
			ready.resolve();
			await Promise.all([first, repeated, second]);

			expect(terminals.create.mock.calls.map(([projectPath]) => projectPath)).toEqual([
				'/work/a',
				'/work/b',
			]);
		});
	});

	it('deletes an exited terminal when its tab closes', async () => {
		const { coordinator, layout, terminals } = createHarness();
		const terminalId = 'terminal-exited';
		terminals.sessions[terminalId] = {
			metadata: { ...terminalMetadata(terminalId), processStatus: 'exited', exitCode: 0 },
			attachmentState: 'detached',
		};
		await coordinator.openTerminalSession(terminalId, 'window-main');
		const surfaceId = terminalSurfaceId(terminalId);

		await expect(coordinator.closeSurface(surfaceId)).resolves.toBe(true);

		expect(terminals.requestTermination).toHaveBeenCalledWith(terminalId, expect.any(String));
		expect(terminals.disposeTerminatedSession).toHaveBeenCalledWith(terminalId);
		expect(layout.surface(surfaceId)).toBeNull();
		expect(layout.snapshot.unplacedTerminalIds).not.toContain(terminalId);
	});

	it('keeps an exited terminal unplaced and reuses its cleanup request after a network failure', async () => {
		const requestIds: string[] = [];
		const terminate = vi
			.fn()
			.mockImplementationOnce(async (_terminalId: string, requestId: string) => {
				requestIds.push(requestId);
				throw new TypeError('network lost');
			})
			.mockImplementationOnce(async (_terminalId: string, requestId: string) => {
				requestIds.push(requestId);
			});
		const { coordinator, layout, terminals } = createHarness({ terminate });
		const terminalId = 'terminal-cleanup-retry';
		terminals.sessions[terminalId] = {
			metadata: { ...terminalMetadata(terminalId), processStatus: 'exited', exitCode: 1 },
			attachmentState: 'detached',
		};
		await coordinator.openTerminalSession(terminalId, 'window-main');
		const surfaceId = terminalSurfaceId(terminalId);

		await expect(coordinator.closeSurface(surfaceId)).rejects.toThrow('network lost');

		expect(layout.surface(surfaceId)).toBeNull();
		expect(layout.snapshot.unplacedTerminalIds).toContain(terminalId);
		expect(terminals.disposeTerminatedSession).not.toHaveBeenCalled();

		await coordinator.openTerminalSession(terminalId, 'window-main');
		await expect(coordinator.closeSurface(surfaceId)).resolves.toBe(true);

		expect(requestIds[1]).toBe(requestIds[0]);
		expect(layout.snapshot.unplacedTerminalIds).not.toContain(terminalId);
	});

	it('does not delete an exited terminal when its tab fails to close', async () => {
		const { coordinator, layout, terminals } = createHarness({ failLayoutPublishAt: 2 });
		const terminalId = 'terminal-close-failed';
		terminals.sessions[terminalId] = {
			metadata: { ...terminalMetadata(terminalId), processStatus: 'exited', exitCode: 1 },
			attachmentState: 'detached',
		};
		await coordinator.openTerminalSession(terminalId, 'window-main');
		const surfaceId = terminalSurfaceId(terminalId);

		await expect(coordinator.closeSurface(surfaceId)).rejects.toThrow('layout publication failed');

		expect(layout.surface(surfaceId)).not.toBeNull();
		expect(terminals.requestTermination).not.toHaveBeenCalled();
		expect(terminals.disposeTerminatedSession).not.toHaveBeenCalled();
	});

	it('joins remote deletion while cleaning up an exited terminal tab', async () => {
		const deletion = Promise.withResolvers<void>();
		const terminate = vi.fn(() => deletion.promise);
		const { coordinator, layout, terminals } = createHarness({ terminate });
		const terminalId = 'terminal-cleanup-remote-race';
		terminals.sessions[terminalId] = {
			metadata: { ...terminalMetadata(terminalId), processStatus: 'exited', exitCode: 0 },
			attachmentState: 'detached',
		};
		await coordinator.openTerminalSession(terminalId, 'window-main');
		const surfaceId = terminalSurfaceId(terminalId);

		const closing = coordinator.closeSurface(surfaceId);
		await vi.waitFor(() => expect(terminate).toHaveBeenCalledOnce());
		await coordinator.handleTerminalSessionTerminated(terminalId);
		deletion.resolve();
		await expect(closing).resolves.toBe(true);

		expect(terminate).toHaveBeenCalledOnce();
		expect(layout.surface(surfaceId)).toBeNull();
		expect(layout.snapshot.unplacedTerminalIds).not.toContain(terminalId);
	});

	it('deletes only exited terminals when their whole window closes', async () => {
		const { coordinator, layout, terminals } = createHarness();
		await coordinator.openSingleton('git-history');
		const windowId = windowIdOfSurface(layout.snapshot.desktopRoot, 'singleton:git-history')!;
		const runningTerminalId = 'terminal-window-running';
		const exitedTerminalId = 'terminal-window-exited';
		terminals.sessions[runningTerminalId] = {
			metadata: terminalMetadata(runningTerminalId),
			attachmentState: 'attached',
		};
		terminals.sessions[exitedTerminalId] = {
			metadata: {
				...terminalMetadata(exitedTerminalId),
				processStatus: 'exited',
				exitCode: 2,
			},
			attachmentState: 'detached',
		};
		await coordinator.openTerminalSession(runningTerminalId, windowId);
		await coordinator.openTerminalSession(exitedTerminalId, windowId);

		await expect(coordinator.closeWindow(windowId)).resolves.toBe(true);

		expect(terminals.requestTermination).toHaveBeenCalledOnce();
		expect(terminals.requestTermination).toHaveBeenCalledWith(exitedTerminalId, expect.any(String));
		expect(terminals.disposeTerminatedSession).toHaveBeenCalledWith(exitedTerminalId);
		expect(terminals.disposeTerminatedSession).not.toHaveBeenCalledWith(runningTerminalId);
		expect(layout.snapshot.unplacedTerminalIds).toContain(runningTerminalId);
		expect(layout.snapshot.unplacedTerminalIds).not.toContain(exitedTerminalId);
	});

	it('rejects tab moves while explicit terminal termination owns the destructive reservation', async () => {
		const termination = Promise.withResolvers<void>();
		const terminate = vi.fn(() => termination.promise);
		const { coordinator, layout, terminals } = createHarness({ terminate });
		const terminalId = 'terminal-1';
		terminals.sessions[terminalId] = {
			metadata: { ...terminalMetadata(terminalId), title: 'Build logs' },
			attachmentState: 'attached',
		};
		await coordinator.openTerminalSession(terminalId, 'window-main');
		const surfaceId = terminalSurfaceId(terminalId);

		const terminationRequest = coordinator.terminateTerminalSession(terminalId);
		expect(coordinator.closeGuardRequest?.surfaceId).toBe(surfaceId);
		expect(coordinator.closeGuardRequest?.title).toBe('Terminate Build logs?');
		coordinator.resolveCloseGuard(true);
		await Promise.resolve();
		await coordinator.openSingleton('git-history');
		const historyWindowId = windowIdOfSurface(
			layout.snapshot.desktopRoot,
			'singleton:git-history',
		)!;
		await coordinator.moveTabToWindow(surfaceId, historyWindowId);
		expect(windowTabs(layout.snapshot, 'window-main').order).toContain(surfaceId);
		expect(windowTabs(layout.snapshot, historyWindowId).order).not.toContain(surfaceId);

		termination.resolve();
		await expect(terminationRequest).resolves.toBe(true);
		expect(layout.surface(surfaceId)).toBeNull();
		expect(terminals.disposeTerminatedSession).toHaveBeenCalledWith(terminalId);
	});

	it('removes a remotely terminated terminal after local Terminate is cancelled', async () => {
		const { coordinator, layout, terminals } = createHarness();
		const terminalId = 'terminal-remote-cancel';
		terminals.sessions[terminalId] = {
			metadata: terminalMetadata(terminalId),
			attachmentState: 'attached',
		};
		await coordinator.openTerminalSession(terminalId, 'window-main');
		const surfaceId = terminalSurfaceId(terminalId);

		const terminate = coordinator.terminateTerminalSession(terminalId);
		expect(coordinator.closeGuardRequest?.surfaceId).toBe(surfaceId);
		await coordinator.handleTerminalSessionTerminated(terminalId);
		coordinator.resolveCloseGuard(false);

		await expect(terminate).resolves.toBe(false);
		expect(layout.surface(surfaceId)).toBeNull();
		expect(terminals.requestTermination).not.toHaveBeenCalled();
	});

	it('joins remote termination into a confirmed local Terminate without another request', async () => {
		const { coordinator, layout, terminals } = createHarness();
		const terminalId = 'terminal-remote-confirm';
		terminals.sessions[terminalId] = {
			metadata: terminalMetadata(terminalId),
			attachmentState: 'attached',
		};
		await coordinator.openTerminalSession(terminalId, 'window-main');
		const surfaceId = terminalSurfaceId(terminalId);

		const terminate = coordinator.terminateTerminalSession(terminalId);
		expect(coordinator.closeGuardRequest?.surfaceId).toBe(surfaceId);
		await coordinator.handleTerminalSessionTerminated(terminalId);
		coordinator.resolveCloseGuard(true);

		await expect(terminate).resolves.toBe(true);
		expect(layout.surface(surfaceId)).toBeNull();
		expect(terminals.requestTermination).not.toHaveBeenCalled();
	});

	it('blocks destructive Close while accepted file or Commit work is pending', async () => {
		const { coordinator, layout } = createHarness({
			filePendingMutationCount: 1,
			commitCanClose: false,
		});
		await coordinator.placeFileSession('saving', { type: 'window', windowId: 'window-main' });
		await coordinator.openSingletonAsTab('commit', 'window-main');

		expect(coordinator.isSurfaceCloseBlocked(fileSurfaceId('saving'))).toBe(true);
		expect(coordinator.isSurfaceCloseBlocked('singleton:commit')).toBe(true);
		await expect(coordinator.closeSurface(fileSurfaceId('saving'))).resolves.toBe(false);
		await expect(coordinator.closeSurface('singleton:commit')).resolves.toBe(false);
		expect(windowTabs(layout.snapshot, 'window-main').order).toContain(fileSurfaceId('saving'));
		expect(windowTabs(layout.snapshot, 'window-main').order).toContain('singleton:commit');
	});

	it('blocks the invoking Git singleton while its branch mutation is pending', async () => {
		const { coordinator } = createHarness({ pendingGitSurfaceIds: ['singleton:git'] });

		expect(coordinator.isSurfaceCloseBlocked('singleton:git')).toBe(true);
		await expect(coordinator.closeSurface('singleton:git')).resolves.toBe(false);
	});

	it('enters fullscreen without destructive confirmation for hidden dirty surfaces', async () => {
		const confirmDestructive = vi.fn(async () => true);
		const { coordinator, layout } = createHarness({ confirmDestructive });
		await coordinator.openSingleton('git-history');
		const historyWindowId = windowIdOfSurface(
			layout.snapshot.desktopRoot,
			'singleton:git-history',
		)!;
		await coordinator.placeFileSession('fullscreen-reserved', {
			type: 'window',
			windowId: historyWindowId,
		});

		await expect(coordinator.enterWindowFullscreen('window-main')).resolves.toBe(true);

		expect(confirmDestructive).not.toHaveBeenCalled();
		expect(layout.snapshot.fullscreenWindowId).toBe('window-main');
		expect(windowCountOf(layout.snapshot)).toBe(3);
		expect(layout.surface(fileSurfaceId('fullscreen-reserved'))).not.toBeNull();
	});

	it('publishes placement before awaiting the exact destination frame', async () => {
		const frames = new SurfaceFrameRegistry();
		const { coordinator, layout } = createHarness({ surfaceFrames: frames });
		const opening = coordinator.openSingletonAsTab('files', 'window-main');
		await vi.waitFor(() =>
			expect(windowTabs(layout.snapshot, 'window-main').activeId).toBe('singleton:files'),
		);
		expect(coordinator.frameVersion('singleton:files')).toBe(1);

		const attachRetainedRenderer = vi.fn();
		frames.register('singleton:files', 'window-main', {
			element: document.createElement('div'),
			attachRetainedRenderer,
			focusPrimary: vi.fn(),
		});
		await opening;

		expect(attachRetainedRenderer).toHaveBeenCalledOnce();
		expect(coordinator.attachmentErrors['singleton:files']).toBeUndefined();
	});

	it('reveals a retained renderer before retrying an attachment error', async () => {
		const frames = new SurfaceFrameRegistry();
		const { coordinator, layout } = createHarness({ surfaceFrames: frames });
		const opening = coordinator.openSingletonAsTab('files', 'window-main');
		await vi.waitFor(() =>
			expect(windowTabs(layout.snapshot, 'window-main').activeId).toBe('singleton:files'),
		);
		const failedBridge = new SurfaceFrameBridge();
		const failedActivation = vi.fn(() => failedBridge.activate());
		frames.register('singleton:files', 'window-main', {
			element: document.createElement('div'),
			attachRetainedRenderer: failedActivation,
			focusPrimary: vi.fn(),
		});
		await vi.waitFor(() => expect(failedActivation).toHaveBeenCalledOnce());
		failedBridge.provideRenderer({
			attach: vi.fn(async () => {
				throw new Error('renderer failed');
			}),
			detach: vi.fn(),
			focusPrimary: vi.fn(),
		});
		await opening;
		expect(coordinator.attachmentErrors['singleton:files']).toBe('renderer failed');

		failedBridge.deactivate();
		const retry = coordinator.retryPresentation('singleton:files', 'window-main');
		expect(coordinator.attachmentErrors['singleton:files']).toBeUndefined();
		await vi.waitFor(() => expect(coordinator.frameVersion('singleton:files')).toBe(2));
		const retryBridge = new SurfaceFrameBridge();
		const attachRetainedRenderer = vi.fn(() => retryBridge.activate());
		frames.register('singleton:files', 'window-main', {
			element: document.createElement('div'),
			attachRetainedRenderer,
			focusPrimary: vi.fn(),
		});
		await vi.waitFor(() => expect(attachRetainedRenderer).toHaveBeenCalledOnce());
		retryBridge.provideRenderer({
			attach: vi.fn(),
			detach: vi.fn(),
			focusPrimary: vi.fn(),
		});
		await retry;

		expect(coordinator.attachmentErrors['singleton:files']).toBeUndefined();
	});

	it('does not let an older frame retry reclaim focus after another presentation opens', async () => {
		const frames = new SurfaceFrameRegistry();
		const { coordinator, layout } = createHarness({
			surfaceFrames: frames,
			initialActiveSurfaceId: 'singleton:git',
		});
		const gitAttachment = Promise.withResolvers<void>();
		const attachGit = vi.fn(() => gitAttachment.promise);
		const focusGit = vi.fn();
		const retry = coordinator.retryPresentation('singleton:git', 'window-main');
		await vi.waitFor(() => expect(coordinator.frameVersion('singleton:git')).toBe(1));
		frames.register('singleton:git', 'window-main', {
			element: document.createElement('div'),
			attachRetainedRenderer: attachGit,
			focusPrimary: focusGit,
		});
		await vi.waitFor(() => expect(attachGit).toHaveBeenCalledOnce());

		const focusPullRequests = vi.fn();
		const focusNext = coordinator.focusSurface('singleton:pull-requests');
		await vi.waitFor(() =>
			expect(windowTabs(layout.snapshot, 'window-main').activeId).toBe('singleton:pull-requests'),
		);
		frames.register('singleton:pull-requests', 'window-main', {
			element: document.createElement('div'),
			attachRetainedRenderer: vi.fn(),
			focusPrimary: focusPullRequests,
		});
		await focusNext;
		expect(coordinator.lastFocusedSurfaceId).toBe('singleton:pull-requests');
		expect(focusPullRequests).toHaveBeenCalledOnce();

		gitAttachment.resolve();
		await retry;

		expect(focusGit).not.toHaveBeenCalled();
	});

	it('publishes responsive mode with the layout and replaces a hidden focus owner', async () => {
		const { coordinator, appShell, layout } = createHarness();
		coordinator.focusOwner = { kind: 'surface', surfaceId: 'singleton:git' };
		coordinator.lastFocusedSurfaceId = CANONICAL_CHAT_SURFACE_ID;

		await coordinator.enterMobilePresentation();

		expect(coordinator.isMobile).toBe(true);
		expect(appShell.isMobile).toBe(true);
		expect(layout.snapshot.mobileActiveSurfaceId).toBe(CANONICAL_CHAT_SURFACE_ID);
		expect(coordinator.focusOwner).toEqual({
			kind: 'surface',
			surfaceId: CANONICAL_CHAT_SURFACE_ID,
		});
	});

	it('focuses the presented surface when a responsive handoff settles', async () => {
		const { coordinator, appShell } = createHarness();
		appShell.requestComposerFocus.mockClear();

		await coordinator.enterMobilePresentation();

		await vi.waitFor(() => expect(appShell.requestComposerFocus).toHaveBeenCalledOnce());
	});

	it.each([false, true])(
		'settles desktop handoff reconciliation (explicitChromeFocus=%s)',
		async (explicitChromeFocus) => {
			let desktopPublications = 0;
			let returningToDesktop = false;
			const { coordinator, appShell } = createHarness({
				onLayoutChanged: () => {
					if (!returningToDesktop || ++desktopPublications !== 2) return;
					if (explicitChromeFocus) {
						coordinator.noteWindowChromeFocus('window-main', CANONICAL_CHAT_SURFACE_ID);
					}
				},
			});
			await coordinator.enterMobilePresentation();
			await tick();
			appShell.requestComposerFocus.mockClear();
			returningToDesktop = true;

			await coordinator.exitMobilePresentation();
			await tick();

			expect(desktopPublications).toBe(2);
			if (explicitChromeFocus) {
				expect(coordinator.focusOwner).toEqual({
					kind: 'window-chrome',
					windowId: 'window-main',
					surfaceId: CANONICAL_CHAT_SURFACE_ID,
				});
			}
			expect(appShell.requestComposerFocus).toHaveBeenCalledTimes(explicitChromeFocus ? 0 : 1);
		},
	);

	it.each(['enter', 'exit'] as const)(
		'leaves an open menu focused when a responsive %s handoff settles',
		async (direction) => {
			const { coordinator, appShell, transientLayers } = createHarness();
			if (direction === 'exit') await coordinator.enterMobilePresentation();
			const closeMenuLayer = openMenuLayer(transientLayers);
			appShell.requestComposerFocus.mockClear();

			try {
				if (direction === 'enter') await coordinator.enterMobilePresentation();
				else await coordinator.exitMobilePresentation();
				await tick();
				await tick();

				expect(coordinator.isMobile).toBe(direction === 'enter');
				expect(appShell.requestComposerFocus).not.toHaveBeenCalled();
			} finally {
				closeMenuLayer();
			}
		},
	);

	it.each([false, true])(
		'settles a responsive handoff without stealing focus from a menu opened while it runs (layered=%s)',
		async (layered) => {
			const frames = new SurfaceFrameRegistry();
			const { coordinator, layout, transientLayers } = createHarness({ surfaceFrames: frames });
			const focusingDesktop = coordinator.focusSurface('singleton:git');
			await vi.waitFor(() => expect(coordinator.frameVersion('singleton:git')).toBe(1));
			frames.register('singleton:git', 'window-main', {
				element: document.createElement('div'),
				attachRetainedRenderer: vi.fn(),
				focusPrimary: vi.fn(),
			});
			await focusingDesktop;

			const entering = coordinator.enterMobilePresentation();
			await vi.waitFor(() => expect(coordinator.frameVersion('singleton:git')).toBe(2));
			expect(layout.snapshot.mobileActiveSurfaceId).toBe('singleton:git');
			const closeMenuLayer = layered ? openMenuLayer(transientLayers) : null;
			try {
				const focusPrimary = vi.fn();
				frames.register('singleton:git', 'mobile', {
					element: document.createElement('div'),
					attachRetainedRenderer: vi.fn(),
					focusPrimary,
				});
				await entering;
				await tick();
				await tick();

				expect(focusPrimary).toHaveBeenCalledTimes(layered ? 0 : 1);
			} finally {
				closeMenuLayer?.();
			}
		},
	);

	it('honors the newest responsive request when breakpoint changes overlap', async () => {
		const { coordinator, appShell } = createHarness();

		await Promise.all([
			coordinator.enterMobilePresentation(),
			coordinator.exitMobilePresentation(),
		]);

		expect(coordinator.isMobile).toBe(false);
		expect(appShell.isMobile).toBe(false);
	});

	it.each(['git-history', 'git-compare', 'chat-map', 'chat-canvas', 'pull-requests'] as const)(
		'closes mobile-only %s and returns to Chat',
		async (kind) => {
			const { coordinator, layout, singletons } = createHarness();
			const surfaceId = `singleton:${kind}`;
			if (layout.surface(surfaceId)) await coordinator.closeSurface(surfaceId);
			await coordinator.enterMobilePresentation();
			await coordinator.focusMobileSingleton(kind);

			expect(layout.snapshot.mobileActiveSurfaceId).toBe(surfaceId);
			expect(layout.snapshot.mobileOnlySurfaceIds).toContain(surfaceId);
			await expect(coordinator.closeSurface(surfaceId)).resolves.toBe(true);

			expect(layout.surface(surfaceId)).toBeNull();
			expect(layout.snapshot.mobileActiveSurfaceId).toBe(CANONICAL_CHAT_SURFACE_ID);
			expect(singletons.disposeSurface).toHaveBeenCalledWith(kind);
			await coordinator.focusMobileSingleton(kind);
			expect(layout.snapshot.mobileActiveSurfaceId).toBe(surfaceId);
		},
	);

	it('returns from a removed mobile-active window tab to an inactive Chat tab', async () => {
		const { coordinator, layout } = createHarness();
		await coordinator.focusSurface('singleton:git');
		await coordinator.enterMobilePresentation();

		expect(layout.snapshot.mobileActiveSurfaceId).toBe('singleton:git');
		await expect(coordinator.closeSurface('singleton:git')).resolves.toBe(true);

		expect(layout.surface('singleton:git')).toBeNull();
		expect(layout.snapshot.mobileActiveSurfaceId).toBe(CANONICAL_CHAT_SURFACE_ID);
	});

	it('returns from a removed mobile-active tab to the prior tab in its source window', async () => {
		const { coordinator, layout } = createHarness();
		await coordinator.moveTabToWindow('singleton:git', 'window-files');
		await coordinator.focusSurface('singleton:git');
		await coordinator.enterMobilePresentation();

		expect(layout.snapshot.mobileActiveSurfaceId).toBe('singleton:git');
		await expect(coordinator.closeSurface('singleton:git')).resolves.toBe(true);

		expect(layout.surface('singleton:git')).toBeNull();
		expect(layout.snapshot.mobileActiveSurfaceId).toBe(CANONICAL_FILES_SURFACE_ID);
	});

	it('destroys every mobile-only Git view on responsive desktop return', async () => {
		const { coordinator, layout, singletons } = createHarness();
		await coordinator.enterMobilePresentation();
		await coordinator.focusMobileSingleton('git-history');
		await coordinator.focusMobileSingleton('git-compare');

		await coordinator.exitMobilePresentation();

		expect(coordinator.isMobile).toBe(false);
		expect(layout.surface('singleton:git-history')).toBeNull();
		expect(layout.surface('singleton:git-compare')).toBeNull();
		expect(singletons.disposeSurface).toHaveBeenCalledWith('git-history');
		expect(singletons.disposeSurface).toHaveBeenCalledWith('git-compare');
	});

	it('disposes a removed Git view when mobile re-entry supersedes desktop reconciliation', async () => {
		const context: {
			coordinator?: WorkspaceCoordinator;
			layout?: ReturnType<typeof createWorkspaceLayoutStore>;
		} = {};
		let reentry: Promise<void> | null = null;
		let triggerReentry = false;
		const harness = createHarness({
			onLayoutChanged: () => {
				if (triggerReentry && !context.layout?.surface('singleton:git-compare') && !reentry) {
					reentry = context.coordinator?.enterMobilePresentation() ?? null;
				}
			},
		});
		context.coordinator = harness.coordinator;
		context.layout = harness.layout;
		await harness.coordinator.enterMobilePresentation();
		await harness.coordinator.focusMobileSingleton('git-compare');
		triggerReentry = true;

		await harness.coordinator.exitMobilePresentation();
		await reentry;

		expect(harness.coordinator.isMobile).toBe(true);
		expect(harness.layout.surface('singleton:git-compare')).toBeNull();
		expect(harness.singletons.disposeSurface).toHaveBeenCalledWith('git-compare');
	});

	it('preserves a desktop-owned Git view across a mobile presentation', async () => {
		const { coordinator, layout, singletons } = createHarness();
		await coordinator.openSingletonAsTab('git-history', 'window-main');
		await coordinator.enterMobilePresentation();
		await coordinator.focusMobileSingleton('git-history');

		await coordinator.exitMobilePresentation();

		expect(windowTabs(layout.snapshot, 'window-main').order).toContain('singleton:git-history');
		expect(layout.surface('singleton:git-history')).not.toBeNull();
		expect(singletons.disposeSurface).not.toHaveBeenCalledWith('git-history');
	});

	it('rolls back a failed desktop return and remains retryable', async () => {
		const { coordinator, layout } = createHarness({ failLayoutPublishAt: 4 });
		await coordinator.enterMobilePresentation();
		await coordinator.focusMobileSingleton('git-history');

		await expect(coordinator.exitMobilePresentation()).rejects.toThrow('layout publication failed');
		expect(coordinator.isMobile).toBe(true);
		expect(layout.surface('singleton:git-history')).not.toBeNull();

		await expect(coordinator.exitMobilePresentation()).resolves.toBeUndefined();
		expect(coordinator.isMobile).toBe(false);
		expect(layout.surface('singleton:git-history')).toBeNull();
	});

	it('prepares a queued commit for the presentation mode active in its arbiter turn', async () => {
		const { coordinator, singletons } = createHarness();

		const enterMobile = coordinator.enterMobilePresentation();
		const queuedFocus = coordinator.focusSurface('singleton:git');
		await Promise.all([enterMobile, queuedFocus]);

		expect(coordinator.isMobile).toBe(true);
		const gitVisibility = singletons.setPresentationVisible.mock.calls.filter(
			([kind]) => kind === 'git',
		);
		expect(gitVisibility.at(-1)).toEqual(['git', false]);
	});

	it('routes configurable file shortcuts through the command registry', async () => {
		const { coordinator, transientLayers } = createHarness();
		await coordinator.placeFileSession('shortcut-file', {
			type: 'window',
			windowId: 'window-main',
		});
		coordinator.focusOwner = {
			kind: 'surface',
			surfaceId: fileSurfaceId('shortcut-file'),
		};
		const execute = vi.fn(async () => true);
		const dispatcher = createShortcutDispatcher(coordinator, transientLayers, {
			commands: { execute, isEnabled: () => true },
			localSettings: { globalShortcuts: { 'file-save': { key: 'k', ctrl: true } } },
		});
		const event = new KeyboardEvent('keydown', {
			key: 'k',
			ctrlKey: true,
			cancelable: true,
		});

		dispatcher.handle(event);

		expect(event.defaultPrevented).toBe(true);
		expect(execute).toHaveBeenCalledWith('file.save', {
			viewId: 'shortcut-file',
			surfaceId: fileSurfaceId('shortcut-file'),
		});
	});

	it('routes core editor shortcuts through the command registry', async () => {
		const { coordinator, transientLayers } = createHarness();
		await coordinator.placeFileSession('shortcut-file', {
			type: 'window',
			windowId: 'window-main',
		});
		coordinator.focusOwner = {
			kind: 'surface',
			surfaceId: fileSurfaceId('shortcut-file'),
		};
		const execute = vi.fn(async () => true);
		const dispatcher = createShortcutDispatcher(coordinator, transientLayers, {
			commands: { execute, isEnabled: () => true },
		});
		const event = new KeyboardEvent('keydown', {
			key: 'ArrowDown',
			altKey: true,
			cancelable: true,
		});

		dispatcher.handle(event);

		expect(event.defaultPrevented).toBe(true);
		expect(execute).toHaveBeenCalledWith('editor.move-line-down', {
			viewId: 'shortcut-file',
			surfaceId: fileSurfaceId('shortcut-file'),
		});
	});

	it('leaves composing editor shortcuts to the input method', async () => {
		const { coordinator, transientLayers } = createHarness();
		await coordinator.placeFileSession('shortcut-file', {
			type: 'window',
			windowId: 'window-main',
		});
		coordinator.focusOwner = {
			kind: 'surface',
			surfaceId: fileSurfaceId('shortcut-file'),
		};
		const execute = vi.fn(async () => true);
		const dispatcher = createShortcutDispatcher(coordinator, transientLayers, {
			commands: { execute, isEnabled: () => true },
		});
		const event = new KeyboardEvent('keydown', {
			key: 'ArrowDown',
			altKey: true,
			cancelable: true,
		});
		Object.defineProperty(event, 'isComposing', { value: true });

		dispatcher.handle(event);

		expect(event.defaultPrevented).toBe(false);
		expect(execute).not.toHaveBeenCalled();
	});

	it('does not route shortcuts through a stale hidden surface owner', () => {
		const { coordinator, transientLayers } = createHarness();
		coordinator.focusOwner = { kind: 'surface', surfaceId: 'singleton:pull-requests' };
		const dispatcher = createShortcutDispatcher(coordinator, transientLayers);
		const handler = vi.fn(() => true);
		dispatcher.registerSurface('singleton:pull-requests', handler);

		dispatcher.handle(new KeyboardEvent('keydown', { key: 'x' }));

		expect(handler).not.toHaveBeenCalled();
	});

	it('routes chat navigation shortcuts within a main-inert chat list', () => {
		const { coordinator, transientLayers } = createHarness();
		const requestNavigateChatBelow = vi.fn();
		const dispatcher = createShortcutDispatcher(coordinator, transientLayers, {
			navigation: {
				requestNavigateChatAbove: vi.fn(),
				requestNavigateChatBelow,
			},
		});
		const chatList = document.createElement('div');
		chatList.dataset.workspaceChatList = '';
		const target = document.createElement('button');
		chatList.append(target);
		document.body.append(chatList);
		const unregister = transientLayers.register({
			id: 'mobile-chat-list',
			kind: 'sidebar-overlay',
			modality: 'main-inert',
			isOpen: () => true,
			element: () => chatList,
			onEscape: () => true,
			restoreFocus: () => undefined,
		});
		target.addEventListener('keydown', (event) => dispatcher.handle(event));
		const event = new KeyboardEvent('keydown', {
			key: 'n',
			ctrlKey: true,
			shiftKey: true,
			bubbles: true,
			cancelable: true,
		});

		target.dispatchEvent(event);

		expect(event.defaultPrevented).toBe(true);
		expect(requestNavigateChatBelow).toHaveBeenCalledOnce();
		unregister();
		chatList.remove();
	});

	it('does not restore focus or recency after a presentation is superseded', async () => {
		const frames = new SurfaceFrameRegistry();
		const { coordinator, layout } = createHarness({ surfaceFrames: frames });
		const focusGit = coordinator.focusSurface('singleton:git');
		await vi.waitFor(() =>
			expect(windowTabs(layout.snapshot, 'window-main').activeId).toBe('singleton:git'),
		);

		const focusPullRequests = coordinator.focusSurface('singleton:pull-requests');
		await vi.waitFor(() =>
			expect(windowTabs(layout.snapshot, 'window-main').activeId).toBe('singleton:pull-requests'),
		);
		const focusPrimary = vi.fn();
		frames.register('singleton:pull-requests', 'window-main', {
			element: document.createElement('div'),
			attachRetainedRenderer: vi.fn(),
			focusPrimary,
		});

		await Promise.all([focusGit, focusPullRequests]);
		expect(coordinator.lastFocusedSurfaceId).toBe('singleton:pull-requests');
		expect(focusPrimary).toHaveBeenCalledOnce();
	});

	it('reports a published file as placed when its presentation is superseded', async () => {
		const frames = new SurfaceFrameRegistry();
		const { coordinator, layout } = createHarness({ surfaceFrames: frames });
		const surfaceId = fileSurfaceId('superseded');
		const placement = coordinator.placeFileSession('superseded', {
			type: 'window',
			windowId: 'window-main',
		});
		await vi.waitFor(() =>
			expect(windowTabs(layout.snapshot, 'window-main').activeId).toBe(surfaceId),
		);

		const focusGit = coordinator.focusSurface('singleton:git');
		await vi.waitFor(() =>
			expect(windowTabs(layout.snapshot, 'window-main').activeId).toBe('singleton:git'),
		);
		frames.register('singleton:git', 'window-main', {
			element: document.createElement('div'),
			attachRetainedRenderer: vi.fn(),
			focusPrimary: vi.fn(),
		});

		await expect(placement).resolves.toBe('placed');
		await focusGit;
		expect(layout.surface(surfaceId)).not.toBeNull();
	});

	it('keeps newer Chat reuse and navigation when an older Chat presentation settles', async () => {
		const frames = new SurfaceFrameRegistry();
		const { coordinator, layout, appShell } = createHarness({ surfaceFrames: frames });
		await coordinator.showChatInCurrentWindow('chat-a');
		const chatBWindowId = await coordinator.openChatInNewWindow('chat-b', 'window-main', 'right');
		const chatBSurfaceId = chatViewSurfaceId(chatBWindowId);
		await coordinator.enterWindowFullscreen(chatBWindowId);
		appShell.requestComposerFocus.mockClear();
		let selectedChatId: string | null = 'chat-b';
		const navigateToChat = vi.fn(async () => undefined);
		const navigationComposerFocus = vi.fn();
		const requestSidebarRecenter = vi.fn();
		const chatNavigation = new AppShellChatNavigationController({
			routeChatId: 'chat-b',
			get selectedChatId() {
				return selectedChatId;
			},
			isLoadingChats: false,
			get focusedChatId() {
				return coordinator.focusedChatId;
			},
			hasChat: (chatId) => chatId === 'chat-a' || chatId === 'chat-b',
			showChatInCurrentWindow: (chatId) => coordinator.showChatInCurrentWindow(chatId),
			setSelectedChatId: (chatId) => {
				selectedChatId = chatId;
			},
			navigateToChat,
			navigateToBareRoute: vi.fn(async () => undefined),
			requestComposerFocus: navigationComposerFocus,
			requestSidebarRecenter,
			reportOpenError: vi.fn(),
			reportDeleteError: vi.fn(),
		});

		const focusChatA = chatNavigation.showChatInCurrentWindow('chat-a', { navigate: true });
		await vi.waitFor(() => {
			expect(layout.snapshot.fullscreenWindowId).toBeNull();
			expect(coordinator.currentWindowId).toBe('window-main');
			expect(coordinator.frameVersion('singleton:files')).toBe(1);
		});

		await coordinator.showChatInCurrentWindow('chat-b');
		expect(coordinator.currentWindowId).toBe(chatBWindowId);
		appShell.requestComposerFocus.mockClear();

		frames.register('singleton:files', 'window-files', {
			element: document.createElement('div'),
			attachRetainedRenderer: vi.fn(),
			focusPrimary: vi.fn(),
		});
		await focusChatA;
		await tick();

		expect(coordinator.currentWindowId).toBe(chatBWindowId);
		expect(coordinator.lastFocusedSurfaceId).toBe(chatBSurfaceId);
		expect(coordinator.focusOwner).toEqual({ kind: 'surface', surfaceId: chatBSurfaceId });
		expect(coordinator.composerAnchorSurfaceId).toBe(chatBSurfaceId);
		expect(appShell.requestComposerFocus).not.toHaveBeenCalled();
		expect(selectedChatId).toBe('chat-b');
		expect(navigateToChat).not.toHaveBeenCalled();
		expect(navigationComposerFocus).not.toHaveBeenCalled();
		expect(requestSidebarRecenter).not.toHaveBeenCalled();
	});

	it('keeps a later Chat focus when an older file presentation settles', async () => {
		const frames = new SurfaceFrameRegistry();
		const { coordinator, layout, appShell } = createHarness({ surfaceFrames: frames });
		const filesWindowId = 'window-files' as WorkspaceWindowId;
		coordinator.noteSurfaceFocus('singleton:files');
		const surfaceId = fileSurfaceId('delayed-file');
		const placement = coordinator.placeFileSession('delayed-file', {
			type: 'window',
			windowId: filesWindowId,
		});
		await vi.waitFor(() =>
			expect(windowTabs(layout.snapshot, filesWindowId).activeId).toBe(surfaceId),
		);

		await coordinator.focusSurface(CANONICAL_CHAT_SURFACE_ID);
		const staleFileFocus = vi.fn();
		frames.register(surfaceId, filesWindowId, {
			element: document.createElement('div'),
			attachRetainedRenderer: vi.fn(),
			focusPrimary: staleFileFocus,
		});

		await expect(placement).resolves.toBe('placed');
		expect(coordinator.lastFocusedSurfaceId).toBe(CANONICAL_CHAT_SURFACE_ID);
		expect(appShell.requestComposerFocus).toHaveBeenCalledOnce();
		expect(staleFileFocus).not.toHaveBeenCalled();
	});

	it('keeps later window chrome focus when an older file presentation settles', async () => {
		const frames = new SurfaceFrameRegistry();
		const { coordinator, layout } = createHarness({ surfaceFrames: frames });
		const filesWindowId = 'window-files' as WorkspaceWindowId;
		const surfaceId = fileSurfaceId('delayed-file');
		const placement = coordinator.placeFileSession('delayed-file', {
			type: 'window',
			windowId: filesWindowId,
		});
		await vi.waitFor(() =>
			expect(windowTabs(layout.snapshot, filesWindowId).activeId).toBe(surfaceId),
		);

		coordinator.noteWindowChromeFocus('window-main', CANONICAL_CHAT_SURFACE_ID);
		const staleFileFocus = vi.fn();
		frames.register(surfaceId, filesWindowId, {
			element: document.createElement('div'),
			attachRetainedRenderer: vi.fn(),
			focusPrimary: staleFileFocus,
		});

		await expect(placement).resolves.toBe('placed');
		expect(coordinator.focusOwner).toEqual({
			kind: 'window-chrome',
			windowId: 'window-main',
			surfaceId: CANONICAL_CHAT_SURFACE_ID,
		});
		expect(staleFileFocus).not.toHaveBeenCalled();
	});

	it('focuses an existing surface by activating its window-local tab', async () => {
		const { coordinator, layout } = createHarness();
		await coordinator.openSingletonAsTab('files', 'window-main');
		await coordinator.focusChat();
		expect(windowTabs(layout.snapshot, 'window-main').activeId).toBe(CANONICAL_CHAT_SURFACE_ID);

		await coordinator.focusSurface('singleton:files');

		expect(windowTabs(layout.snapshot, 'window-main').activeId).toBe('singleton:files');
	});

	it('requests composer focus when Chat becomes the focused surface', async () => {
		const { coordinator, appShell } = createHarness({ initialActiveSurfaceId: 'singleton:git' });

		await coordinator.focusChat();

		expect(appShell.requestComposerFocus).toHaveBeenCalledOnce();
	});

	it('activates an inactive window synchronously and focuses its active surface after rendering', async () => {
		const frames = new SurfaceFrameRegistry();
		const { coordinator, appShell } = createHarness({ surfaceFrames: frames });
		coordinator.noteWindowChromeFocus('window-files', 'singleton:files');

		coordinator.activateWindow('window-main');

		expect(coordinator.currentWindowId).toBe('window-main');
		expect(coordinator.lastFocusedSurfaceId).toBe(CANONICAL_CHAT_SURFACE_ID);
		expect(appShell.requestComposerFocus).not.toHaveBeenCalled();
		await tick();
		expect(appShell.requestComposerFocus).toHaveBeenCalledOnce();
	});

	it('promotes a presented pane when keyboard focus enters it', () => {
		const { coordinator } = createHarness();

		coordinator.noteSurfaceFocus('singleton:files');

		expect(coordinator.currentWindowId).toBe('window-files');
		expect(coordinator.lastFocusedSurfaceId).toBe('singleton:files');
		expect(coordinator.focusOwner).toEqual({
			kind: 'surface',
			surfaceId: 'singleton:files',
		});
		expect(coordinator.composerAnchorSurfaceId).toBe(CANONICAL_CHAT_SURFACE_ID);
	});

	it('advances focus ownership only when the focused surface identity changes', () => {
		const { coordinator } = createHarness();
		const initialRevision = coordinator.focusOwnerRevision;

		coordinator.noteSurfaceFocus(CANONICAL_CHAT_SURFACE_ID);
		expect(coordinator.focusOwnerRevision).toBe(initialRevision);

		coordinator.noteChatListFocus();
		coordinator.noteSurfaceFocus(CANONICAL_CHAT_SURFACE_ID);
		expect(coordinator.focusOwnerRevision).toBe(initialRevision + 2);
	});

	it('updates command ownership on pointerdown and defers Chat anchoring until click', () => {
		const { coordinator, layout } = createHarness();
		layout.publish(
			layout.revision,
			reduceWorkspaceLayout(layout.snapshot, [
				{
					type: 'open-chat-in-new-window',
					chatId: 'chat-b',
					targetWindowId: 'window-main',
					edge: 'right',
					newWindowId: 'window-chat',
					partitionId: 'partition-chat',
				},
			]),
		);
		const surfaceId = chatViewSurfaceId('window-chat');

		coordinator.beginWindowPointerInteraction('window-chat', 7);
		coordinator.activateWindow('window-chat');
		coordinator.noteSurfaceFocus(surfaceId);

		expect(coordinator.currentWindowId).toBe('window-chat');
		expect(coordinator.focusOwner).toEqual({ kind: 'surface', surfaceId });
		expect(coordinator.composerAnchorSurfaceId).toBe(CANONICAL_CHAT_SURFACE_ID);

		coordinator.commitWindowPointerInteraction('window-chat');

		expect(coordinator.composerAnchorSurfaceId).toBe(surfaceId);
	});

	it('retains a hidden Chat anchor until its surface is removed', async () => {
		const { coordinator, layout } = createHarness();
		layout.publish(
			layout.revision,
			reduceWorkspaceLayout(layout.snapshot, [
				{
					type: 'open-chat-in-new-window',
					chatId: 'chat-b',
					targetWindowId: 'window-main',
					edge: 'right',
					newWindowId: 'window-chat',
					partitionId: 'partition-chat',
				},
			]),
		);
		await coordinator.openSingletonAsTab('git', 'window-main');

		expect(coordinator.composerAnchorSurfaceId).toBe(CANONICAL_CHAT_SURFACE_ID);

		await expect(coordinator.closeSurface(CANONICAL_CHAT_SURFACE_ID)).resolves.toBe(true);

		expect(coordinator.composerAnchorSurfaceId).toBeNull();
	});

	it('clears cancelled and released pointer gestures without changing the Chat anchor', async () => {
		const { coordinator, layout } = createHarness();
		layout.publish(
			layout.revision,
			reduceWorkspaceLayout(layout.snapshot, [
				{
					type: 'open-chat-in-new-window',
					chatId: 'chat-b',
					targetWindowId: 'window-main',
					edge: 'right',
					newWindowId: 'window-chat',
					partitionId: 'partition-chat',
				},
			]),
		);
		const surfaceId = chatViewSurfaceId('window-chat');

		coordinator.beginWindowPointerInteraction('window-chat', 7);
		coordinator.cancelWindowPointerInteraction('window-chat', 7);
		expect(coordinator.composerAnchorSurfaceId).toBe(CANONICAL_CHAT_SURFACE_ID);

		coordinator.beginWindowPointerInteraction('window-chat', 8);
		coordinator.releaseWindowPointerInteraction('window-chat', 8);
		coordinator.noteSurfaceFocus(surfaceId);
		expect(coordinator.composerAnchorSurfaceId).toBe(CANONICAL_CHAT_SURFACE_ID);

		await new Promise((resolve) => setTimeout(resolve, 0));
		coordinator.noteSurfaceFocus(surfaceId);
		expect(coordinator.composerAnchorSurfaceId).toBe(surfaceId);
	});

	it('moves between tabs in the focused window without wrapping at either boundary', async () => {
		const { coordinator, layout } = createHarness();
		coordinator.focusOwner = { kind: 'surface', surfaceId: CANONICAL_CHAT_SURFACE_ID };

		expect(coordinator.focusPreviousTabInFocusedWindow()).toBe(true);
		expect(windowTabs(layout.snapshot, 'window-main').activeId).toBe(CANONICAL_CHAT_SURFACE_ID);
		expect(coordinator.focusNextTabInFocusedWindow()).toBe(true);
		await vi.waitFor(() =>
			expect(windowTabs(layout.snapshot, 'window-main').activeId).toBe('singleton:git'),
		);

		coordinator.focusOwner = { kind: 'surface', surfaceId: 'singleton:git' };
		expect(coordinator.focusNextTabInFocusedWindow()).toBe(true);
		await vi.waitFor(() =>
			expect(windowTabs(layout.snapshot, 'window-main').activeId).toBe('singleton:pull-requests'),
		);
		coordinator.focusOwner = { kind: 'surface', surfaceId: 'singleton:pull-requests' };
		expect(coordinator.focusNextTabInFocusedWindow()).toBe(true);
		expect(windowTabs(layout.snapshot, 'window-main').activeId).toBe('singleton:pull-requests');
	});

	it('cycles focus across windows with the window focus shortcut', async () => {
		const { coordinator, layout } = createHarness();
		await coordinator.openSingleton('git-history');
		const destinationWindowId = coordinator.windowOf('singleton:git-history');
		if (!destinationWindowId) throw new Error('Expected Git History window');
		const filesWindowId = coordinator.windowOf(CANONICAL_FILES_SURFACE_ID);
		if (!filesWindowId) throw new Error('Expected Files window');
		const activateWindow = vi.spyOn(coordinator, 'activateWindow');
		coordinator.focusOwner = { kind: 'surface', surfaceId: CANONICAL_CHAT_SURFACE_ID };
		const revision = layout.revision;

		coordinator.cycleWindowFocus();
		expect(activateWindow).toHaveBeenLastCalledWith(destinationWindowId);
		expect(layout.revision).toBe(revision);

		coordinator.cycleWindowFocus({ kind: 'surface', surfaceId: 'singleton:git-history' });
		expect(activateWindow).toHaveBeenLastCalledWith(filesWindowId);
		expect(layout.revision).toBe(revision);

		coordinator.cycleWindowFocus({ kind: 'surface', surfaceId: CANONICAL_FILES_SURFACE_ID });
		expect(activateWindow).toHaveBeenLastCalledWith('window-main');
		expect(layout.revision).toBe(revision);
		expect(layout.snapshot.fullscreenWindowId).toBeNull();
	});

	it('does not cycle focus into hidden windows during fullscreen', async () => {
		const { coordinator, layout } = createHarness();
		await coordinator.openSingleton('git-history');
		await coordinator.enterWindowFullscreen('window-main');
		const activateWindow = vi.spyOn(coordinator, 'activateWindow');

		coordinator.cycleWindowFocus({ kind: 'surface', surfaceId: CANONICAL_CHAT_SURFACE_ID });

		expect(activateWindow).not.toHaveBeenCalled();
		expect(layout.snapshot.fullscreenWindowId).toBe('window-main');
	});

	it('skips windows whose active surface is reserved while cycling', async () => {
		const confirmation = Promise.withResolvers<boolean>();
		const { coordinator } = createHarness({
			confirmDestructive: () => confirmation.promise,
			fileEditor: { prepareRendererTransfer: vi.fn() },
		});
		await coordinator.placeFileSession('reserved-file', {
			type: 'new-window',
			anchorWindowId: 'window-main',
		});
		const fileId = fileSurfaceId('reserved-file');
		const fileWindowId = coordinator.windowOf(fileId);
		if (!fileWindowId) throw new Error('Expected File window');
		coordinator.activateWindow(fileWindowId);
		await coordinator.openSingleton('git-history');
		const availableWindowId = coordinator.windowOf('singleton:git-history');
		if (!availableWindowId) throw new Error('Expected Git History window');

		const close = coordinator.closeSurface(fileId);
		await vi.waitFor(() => expect(coordinator.isSurfaceCloseBlocked(fileId)).toBe(true));
		const activateWindow = vi.spyOn(coordinator, 'activateWindow');

		coordinator.cycleWindowFocus({ kind: 'surface', surfaceId: CANONICAL_CHAT_SURFACE_ID });

		expect(activateWindow).toHaveBeenCalledOnce();
		expect(activateWindow).toHaveBeenCalledWith(availableWindowId);
		confirmation.resolve(false);
		await expect(close).resolves.toBe(false);
	});

	it('does not navigate window tabs from the chat list or mobile presentation', async () => {
		const { coordinator, appShell, layout } = createHarness();
		coordinator.focusOwner = { kind: 'chat-list' };
		expect(coordinator.focusNextTabInFocusedWindow()).toBe(false);
		expect(windowTabs(layout.snapshot, 'window-main').activeId).toBe(CANONICAL_CHAT_SURFACE_ID);

		appShell.isMobile = true;
		await coordinator.enterMobilePresentation();
		coordinator.focusOwner = { kind: 'surface', surfaceId: CANONICAL_CHAT_SURFACE_ID };
		expect(coordinator.focusNextTabInFocusedWindow()).toBe(false);
		expect(layout.snapshot.mobileActiveSurfaceId).toBe(CANONICAL_CHAT_SURFACE_ID);
	});

	it('rechecks and clamps partition ratios inside the serialized commit', async () => {
		let min = 0.4;
		let max = 0.6;
		let adjustable = true;
		const resolver = vi.fn<WorkspacePartitionRatioBoundsResolver>((snapshot, partitionId) => {
			const root = snapshot.desktopRoot;
			if (root.type !== 'partition' || root.id !== partitionId) return null;
			return { currentRatio: root.ratio, bounds: { min, max, adjustable } };
		});
		const { coordinator, layout } = createHarness({ resolvePartitionRatioBounds: resolver });
		await coordinator.openSingleton('git-history');
		const root = layout.snapshot.desktopRoot;
		if (root.type !== 'partition') throw new Error('Expected partition root');
		const initialRatio = root.ratio;

		await coordinator.setPartitionRatio(root.id, 0.9);
		expect(layout.snapshot.desktopRoot).toMatchObject({ ratio: 0.6 });
		expect(resolver).toHaveBeenLastCalledWith(
			expect.objectContaining({ desktopRoot: expect.objectContaining({ ratio: initialRatio }) }),
			root.id,
		);

		min = 0.6;
		max = 0.6;
		adjustable = false;
		const revision = layout.revision;
		await coordinator.setPartitionRatio(root.id, 0.2);

		expect(layout.revision).toBe(revision);
		expect(layout.snapshot.desktopRoot).toMatchObject({ ratio: 0.6 });
	});

	it('drops stale partition resize events', async () => {
		const { coordinator, layout } = createHarness({
			resolvePartitionRatioBounds: () => null,
		});
		const revision = layout.revision;

		await coordinator.setPartitionRatio('partition-missing', 0.7);

		expect(layout.revision).toBe(revision);
	});

	it('switches a terminal tab in place and swaps an already placed target', async () => {
		const { coordinator, layout, terminals } = createHarness();
		for (const terminalId of ['one', 'two']) {
			terminals.sessions[terminalId] = {
				metadata: terminalMetadata(terminalId),
				attachmentState: 'attached',
			};
		}
		layout.publish(
			layout.revision,
			reduceWorkspaceLayout(layout.snapshot, [
				{
					type: 'move-tab-to-new-window',
					surfaceId: 'singleton:git',
					targetWindowId: 'window-main',
					edge: 'right',
					newWindowId: 'window-2',
					partitionId: 'partition-1',
				},
				{
					type: 'register-surface',
					surface: { id: terminalSurfaceId('one'), type: 'terminal', terminalId: 'one' },
					windowId: 'window-main',
				},
				{
					type: 'activate-window-tab',
					windowId: 'window-main',
					surfaceId: terminalSurfaceId('one'),
				},
				{
					type: 'register-surface',
					surface: { id: terminalSurfaceId('two'), type: 'terminal', terminalId: 'two' },
					windowId: 'window-2',
				},
			]),
		);

		await coordinator.switchTerminalSurface('one', 'two');

		expect(windowTabs(layout.snapshot, 'window-main').activeId).toBe(terminalSurfaceId('two'));
		expect(windowTabs(layout.snapshot, 'window-2').order).toContain(terminalSurfaceId('one'));
		expect(
			windowTabs(layout.snapshot, 'window-main').order.filter((id) => id.startsWith('terminal:')),
		).toHaveLength(1);
		expect(
			windowTabs(layout.snapshot, 'window-2').order.filter((id) => id.startsWith('terminal:')),
		).toHaveLength(1);
	});

	it('replaces a terminal tab with an unplaced live session', async () => {
		const { coordinator, layout, terminals } = createHarness();
		for (const terminalId of ['one', 'two']) {
			terminals.sessions[terminalId] = {
				metadata: terminalMetadata(terminalId),
				attachmentState: 'attached',
			};
		}
		layout.publish(
			layout.revision,
			reduceWorkspaceLayout(layout.snapshot, [
				{
					type: 'register-surface',
					surface: { id: terminalSurfaceId('one'), type: 'terminal', terminalId: 'one' },
					windowId: 'window-main',
				},
				{
					type: 'activate-window-tab',
					windowId: 'window-main',
					surfaceId: terminalSurfaceId('one'),
				},
			]),
		);

		await coordinator.switchTerminalSurface('one', 'two');

		expect(windowTabs(layout.snapshot, 'window-main').activeId).toBe(terminalSurfaceId('two'));
		expect(layout.snapshot.surfaces[terminalSurfaceId('one')]).toBeUndefined();
		expect(layout.snapshot.unplacedTerminalIds).toContain('one');
		expect(layout.snapshot.unplacedTerminalIds).not.toContain('two');
		expect(terminals.sessions.one).toBeDefined();
	});

	it('creates a terminal by replacing the current tab without closing the prior session', async () => {
		const { coordinator, layout, terminals } = createHarness();
		terminals.sessions.one = {
			metadata: terminalMetadata('one'),
			attachmentState: 'attached',
		};
		terminals.create.mockResolvedValue('two');
		layout.publish(
			layout.revision,
			reduceWorkspaceLayout(layout.snapshot, [
				{
					type: 'register-surface',
					surface: { id: terminalSurfaceId('one'), type: 'terminal', terminalId: 'one' },
					windowId: 'window-main',
				},
				{
					type: 'activate-window-tab',
					windowId: 'window-main',
					surfaceId: terminalSurfaceId('one'),
				},
			]),
		);

		await coordinator.createTerminalReplacing('one', 'terminal-surface:one:window-main');

		expect(windowTabs(layout.snapshot, 'window-main').activeId).toBe(terminalSurfaceId('two'));
		expect(windowTabs(layout.snapshot, 'window-main').order).not.toContain(
			terminalSurfaceId('one'),
		);
		expect(
			windowTabs(layout.snapshot, 'window-main').order.filter((id) => id.startsWith('terminal:')),
		).toHaveLength(1);
		expect(layout.snapshot.unplacedTerminalIds).toContain('one');
		expect(terminals.sessions.one).toBeDefined();
		expect(terminals.requestTermination).not.toHaveBeenCalled();
	});

	it.each(['window', 'replace'] as const)(
		'captures the source terminal host/directory for %s creation',
		async (mode) => {
			const { coordinator, layout, terminals } = createHarness();
			terminals.executorIdFor.mockReturnValue('remote');
			terminals.sessions.one = {
				metadata: { ...terminalMetadata('one'), initialWorkingDirectory: '/remote/project' },
				attachmentState: 'attached',
			};
			terminals.create.mockResolvedValue('two');
			layout.publish(
				layout.revision,
				reduceWorkspaceLayout(layout.snapshot, [
					{
						type: 'register-surface',
						surface: { id: terminalSurfaceId('one'), type: 'terminal', terminalId: 'one' },
						windowId: 'window-main',
					},
					{
						type: 'activate-window-tab',
						windowId: 'window-main',
						surfaceId: terminalSurfaceId('one'),
					},
				]),
			);
			expect(coordinator.terminalCreationExecutorIdFor('window-main')).toBe('remote');
			if (mode === 'window') await coordinator.createTerminal('window-main');
			else await coordinator.createTerminalReplacing('one');
			expect(terminals.create).toHaveBeenCalledWith(
				'/remote/project',
				expect.any(String),
				'remote',
			);
		},
	);

	it('uses the destination base when an existing terminal chooses a different host', async () => {
		const { coordinator, layout, terminals } = createHarness();
		terminals.executorIdFor.mockReturnValue('remote');
		terminals.sessions.one = { metadata: terminalMetadata('one'), attachmentState: 'attached' };
		terminals.create.mockResolvedValue('two');
		layout.publish(
			layout.revision,
			reduceWorkspaceLayout(layout.snapshot, [
				{
					type: 'register-surface',
					surface: { id: terminalSurfaceId('one'), type: 'terminal', terminalId: 'one' },
					windowId: 'window-main',
				},
				{
					type: 'activate-window-tab',
					windowId: 'window-main',
					surfaceId: terminalSurfaceId('one'),
				},
			]),
		);
		await coordinator.createTerminal('window-main', 'synthetic-create', 'local');
		expect(terminals.create).toHaveBeenCalledWith(null, expect.any(String), 'local');
	});

	it.each([undefined, 'remote'])(
		'uses the visible mobile terminal directory for command creation on %s',
		async (executorId) => {
			const { coordinator, layout, terminals } = createHarness();
			terminals.executorIdFor.mockImplementation((id) =>
				id === 'remote-terminal' ? 'remote' : 'local',
			);
			for (const id of ['remote-terminal', 'local-terminal']) {
				terminals.sessions[id] = {
					metadata: { ...terminalMetadata(id), initialWorkingDirectory: `/${id}/project` },
					attachmentState: 'attached',
				};
				await coordinator.openTerminalSession(id, 'window-main');
			}
			await coordinator.enterMobilePresentation();
			await coordinator.switchTerminalSurface('local-terminal', 'remote-terminal');
			expect(windowTabs(layout.snapshot, 'window-main').activeId).toBe(
				terminalSurfaceId('local-terminal'),
			);
			expect(layout.snapshot.mobileActiveSurfaceId).toBe(terminalSurfaceId('remote-terminal'));
			expect(coordinator.terminalCreationExecutorId).toBe('remote');
			terminals.create.mockResolvedValue('new-terminal');
			await coordinator.createTerminalInAvailableSpace('command-menu:new-terminal', executorId);
			expect(terminals.create).toHaveBeenCalledWith(
				'/remote-terminal/project',
				expect.any(String),
				'remote',
			);
		},
	);

	it.each([
		{ firstExecutor: undefined, retryExecutor: 'local' },
		{ firstExecutor: 'local', retryExecutor: undefined },
	])(
		'retains create identity when direct/menu selection changes $firstExecutor to $retryExecutor',
		async ({ firstExecutor, retryExecutor }) => {
			const { coordinator, terminals } = createHarness();
			terminals.create
				.mockImplementationOnce(
					async (directory: string | null, requestId: string, executorId = 'local') => {
						terminals.pendingCreates[requestId] = {
							requestedInitialWorkingDirectory: directory,
							executorId,
						};
						throw new Error('Lost response');
					},
				)
				.mockImplementationOnce(async (_directory: string | null, requestId: string) => {
					delete terminals.pendingCreates[requestId];
					return 'recovered-terminal';
				});
			await expect(
				coordinator.createTerminalInAvailableSpace('entry-point', firstExecutor),
			).rejects.toThrow('Lost response');
			await expect(
				coordinator.createTerminalInAvailableSpace('entry-point', retryExecutor),
			).resolves.toBe('recovered-terminal');
			expect(terminals.create.mock.calls[1]).toEqual(terminals.create.mock.calls[0]);
		},
	);

	it('opens a singleton in a new window and focuses it', async () => {
		const { coordinator, layout } = createHarness();

		await coordinator.openSingleton('git-compare');

		expect(windowCountOf(layout.snapshot)).toBe(3);
		const windowId = windowIdOfSurface(layout.snapshot.desktopRoot, 'singleton:git-compare');
		expect(windowId).not.toBe('window-main');
		expect(windowTabs(layout.snapshot, windowId!).activeId).toBe('singleton:git-compare');
		expect(coordinator.lastFocusedSurfaceId).toBe('singleton:git-compare');
	});

	it('focuses an existing singleton that already owns a window instead of opening another', async () => {
		const { coordinator, layout } = createHarness();
		await coordinator.openSingleton('git-compare');
		const windowId = windowIdOfSurface(layout.snapshot.desktopRoot, 'singleton:git-compare')!;
		await coordinator.focusChat();

		await coordinator.openSingleton('git-compare');

		expect(windowCountOf(layout.snapshot)).toBe(3);
		expect(windowIdOfSurface(layout.snapshot.desktopRoot, 'singleton:git-compare')).toBe(windowId);
		expect(coordinator.lastFocusedSurfaceId).toBe('singleton:git-compare');
	});

	it('focuses an existing background singleton without creating a new window', async () => {
		const { coordinator, layout } = createHarness();

		await coordinator.openSingleton('git');

		expect(windowCountOf(layout.snapshot)).toBe(2);
		expect(windowIdOfSurface(layout.snapshot.desktopRoot, 'singleton:git')).toBe('window-main');
		expect(windowTabs(layout.snapshot, 'window-main').activeId).toBe('singleton:git');
	});

	it('opens a singleton as a tab beyond the window limit', async () => {
		const { coordinator, layout } = createHarness();
		await populateWindowLimitFixture(coordinator);
		expect(windowCountOf(layout.snapshot)).toBe(WORKSPACE_WINDOW_RESOURCE_CEILING);

		await coordinator.openSingleton('commit');
		expect(windowCountOf(layout.snapshot)).toBe(WORKSPACE_WINDOW_RESOURCE_CEILING);
		expect(layout.surface('singleton:commit')).not.toBeNull();
	});

	it('rejects a directional Chat move beyond the window limit', async () => {
		const { coordinator, layout } = createHarness();
		await coordinator.showChatInCurrentWindow('chat-a');
		await populateWindowLimitFixture(coordinator);
		expect(windowCountOf(layout.snapshot)).toBe(WORKSPACE_WINDOW_RESOURCE_CEILING);

		await expect(
			coordinator.moveTabToNewWindow(chatViewSurfaceId('window-main'), 'window-main', 'right'),
		).rejects.toBeInstanceOf(WorkspaceSplitBlockedError);
		expect(layout.surface(chatViewSurfaceId('window-main'))).toMatchObject({ chatId: 'chat-a' });
	});

	it('applies the shared geometry denial to new-window planners and the singleton tab fallback', async () => {
		const resolveSplitAdmission = vi.fn<WorkspaceSplitAdmissionResolver>(() => ({
			allowed: false,
			reason: 'too-small',
		}));
		const { coordinator, layout, terminals } = createHarness({ resolveSplitAdmission });
		terminals.create.mockResolvedValue('terminal-blocked');

		await expect(
			coordinator.openChatInNewWindow('chat-blocked', 'window-main', 'left'),
		).rejects.toMatchObject({ message: 'Not enough space to split this window.' });
		await coordinator.openSingleton('git-history');
		expect(layout.surface('singleton:git-history')).not.toBeNull();
		await expect(
			coordinator.placeFileSession('file-blocked', {
				type: 'new-window',
				anchorWindowId: 'window-main',
			}),
		).rejects.toBeInstanceOf(WorkspaceSplitBlockedError);
		await expect(
			coordinator.createTerminalInNewWindow('window-main', 'command-menu:new-terminal'),
		).rejects.toBeInstanceOf(WorkspaceSplitBlockedError);
		expect(terminals.create).not.toHaveBeenCalled();
		await expect(
			coordinator.moveTabToNewWindow('singleton:git', 'window-main', 'bottom'),
		).rejects.toBeInstanceOf(WorkspaceSplitBlockedError);

		expect(windowCountOf(layout.snapshot)).toBe(2);
		expect(resolveSplitAdmission).toHaveBeenCalledWith(
			expect.anything(),
			expect.objectContaining({
				targetWindowId: 'window-main',
				edge: 'bottom',
				movingSurfaceId: 'singleton:git',
			}),
		);
	});

	it('lets a keyed terminal retry recover an existing placement after admission closes', async () => {
		let admissionOpen = true;
		const resolveSplitAdmission = vi.fn<WorkspaceSplitAdmissionResolver>(() =>
			admissionOpen ? { allowed: true } : { allowed: false, reason: 'too-small' },
		);
		const { coordinator, layout, terminals } = createHarness({ resolveSplitAdmission });
		const requestIds: string[] = [];
		terminals.create
			.mockImplementationOnce(async (_directory: string | null, requestId: string) => {
				requestIds.push(requestId);
				terminals.pendingCreates[requestId] = { requestedInitialWorkingDirectory: _directory, executorId: 'local' };
				throw new Error('network lost');
			})
			.mockImplementationOnce(async (_directory: string | null, requestId: string) => {
				requestIds.push(requestId);
				delete terminals.pendingCreates[requestId];
				return 'terminal-recovered';
			});

		await expect(
			coordinator.createTerminalInNewWindow('window-main', 'command-menu:new-terminal'),
		).rejects.toThrow('network lost');

		const surfaceId = terminalSurfaceId('terminal-recovered');
		layout.publish(
			layout.revision,
			reduceWorkspaceLayout(layout.snapshot, [
				{
					type: 'register-surface',
					surface: { id: surfaceId, type: 'terminal', terminalId: 'terminal-recovered' },
					windowId: 'window-main',
				},
			]),
		);
		admissionOpen = false;

		await expect(
			coordinator.createTerminalInNewWindow('window-main', 'command-menu:new-terminal'),
		).resolves.toBe('terminal-recovered');

		expect(requestIds[1]).toBe(requestIds[0]);
		expect(resolveSplitAdmission).toHaveBeenCalledTimes(1);
		expect(terminals.requestTermination).not.toHaveBeenCalled();
		expect(windowIdOfSurface(layout.snapshot.desktopRoot, surfaceId)).toBe('window-main');
	});

	it('coalesces concurrent singleton opens into one placement', async () => {
		const { coordinator, layout } = createHarness();

		await Promise.all([
			coordinator.openSingletonAsTab('commit', 'window-main'),
			coordinator.openSingletonAsTab('commit', 'window-main'),
		]);

		expect(
			windowTabs(layout.snapshot, 'window-main').order.filter((id) => id === 'singleton:commit'),
		).toHaveLength(1);
		expect(windowTabs(layout.snapshot, 'window-main').activeId).toBe('singleton:commit');
	});

	it('lets an in-flight close win over a window-local singleton reopen', async () => {
		const { coordinator, layout, singletons } = createHarness();
		await coordinator.openSingletonAsTab('commit', 'window-main');

		const closing = coordinator.closeSurface('singleton:commit');
		const reopening = coordinator.openSingletonAsTab('commit', 'window-main');
		await Promise.all([closing, reopening]);

		expect(layout.surface('singleton:commit')).toBeNull();
		expect(singletons.disposeSurface).toHaveBeenCalledWith('commit');
	});

	it('applies concurrent singleton destinations against the latest layout', async () => {
		const { coordinator, layout } = createHarness();
		await coordinator.openSingleton('git-history');
		const historyWindowId = windowIdOfSurface(
			layout.snapshot.desktopRoot,
			'singleton:git-history',
		)!;

		await Promise.all([
			coordinator.openSingletonAsTab('commit', 'window-main'),
			coordinator.openSingletonAsTab('commit', historyWindowId),
		]);

		expect(windowIdOfSurface(layout.snapshot.desktopRoot, 'singleton:commit')).toBe(
			historyWindowId,
		);
		expect(windowTabs(layout.snapshot, historyWindowId).activeId).toBe('singleton:commit');
	});

	it('allows a net-zero edge move at the window limit', async () => {
		const { coordinator, layout } = createHarness();
		await populateWindowLimitFixture(coordinator);
		const sourceWindowId = windowIdOfSurface(layout.snapshot.desktopRoot, 'singleton:files')!;
		expect(windowCountOf(layout.snapshot)).toBe(WORKSPACE_WINDOW_RESOURCE_CEILING);

		await coordinator.moveTabToNewWindow('singleton:files', 'window-main', 'left');

		expect(windowCountOf(layout.snapshot)).toBe(WORKSPACE_WINDOW_RESOURCE_CEILING);
		expect(windowIdOfSurface(layout.snapshot.desktopRoot, 'singleton:files')).not.toBe(
			sourceWindowId,
		);
	});

	it('treats a sole non-Chat tab moved beside its own window as an identity no-op', async () => {
		const { coordinator, layout } = createHarness();
		await coordinator.openSingleton('files');
		const sourceWindowId = windowIdOfSurface(layout.snapshot.desktopRoot, 'singleton:files')!;
		const before = layout.snapshot;

		await coordinator.moveTabToNewWindow('singleton:files', sourceWindowId, 'left');

		expect(layout.snapshot).toBe(before);
		expect(windowIdOfSurface(layout.snapshot.desktopRoot, 'singleton:files')).toBe(sourceWindowId);
	});

	it('derives the Terminal launcher only while first-run layout is still canonical', async () => {
		const canonical = createHarness({ includePortableTabs: false });
		await canonical.coordinator.reconcileTerminals([], { deriveLauncher: true });
		expect(windowTabs(canonical.layout.snapshot, 'window-main').order).toContain(
			'terminal-launcher',
		);

		const changed = createHarness();
		await changed.coordinator.focusSurface('singleton:git');
		await changed.coordinator.reconcileTerminals([], { deriveLauncher: true });
		expect(windowTabs(changed.layout.snapshot, 'window-main').order).not.toContain(
			'terminal-launcher',
		);
	});

	it('recovers every live terminal when no terminal placement survived restoration', async () => {
		const { coordinator, layout } = createHarness();

		await coordinator.reconcileTerminals(['one', 'two'], { deriveLauncher: false });

		expect(windowTabs(layout.snapshot, 'window-main').order).toContain(terminalSurfaceId('one'));
		expect(windowTabs(layout.snapshot, 'window-main').order).toContain(terminalSurfaceId('two'));
		expect(windowTabs(layout.snapshot, 'window-main').activeId).toBe(CANONICAL_CHAT_SURFACE_ID);
	});

	it('reconciles concurrent executor inventories against the latest placement without resurrecting tabs', async () => {
		const { coordinator, layout, terminals } = createHarness();
		const local = ['local-placed', 'local-hidden'];
		const remote = ['remote-placed', 'remote-hidden'];
		const offline = ['offline-placed', 'offline-hidden'];
		terminals.executorIdFor.mockImplementation((id: string) => id.split('-')[0]);
		for (const id of [...local, ...remote, ...offline]) {
			terminals.sessions[id] = { metadata: terminalMetadata(id), attachmentState: 'detached' };
			await coordinator.openTerminalSession(id, 'window-main');
			if (id.endsWith('-hidden')) await coordinator.closeSurface(terminalSurfaceId(id));
		}
		const binding = new TerminalLayoutBinding({
			restoreSource: 'valid',
			workspace: coordinator,
			isLauncherDismissed: () => false,
			onError(error) {
				throw error;
			},
		});
		for (const id of [...local, ...remote]) delete terminals.sessions[id];
		binding.handleSuccessfulList([], 'local');
		binding.handleSuccessfulList([], 'remote');
		await vi.waitFor(() => {
			for (const id of [...local, ...remote]) {
				expect(layout.surface(terminalSurfaceId(id))).toBeNull();
				expect(layout.snapshot.unplacedTerminalIds).not.toContain(id);
			}
		});
		expect(layout.surface(terminalSurfaceId(offline[0]))).not.toBeNull();
		expect(layout.snapshot.unplacedTerminalIds).toContain(offline[1]);
		binding.destroy();
	});

	it('does not restore a terminal removed after its executor inventory queued layout reconciliation', async () => {
		const { coordinator, layout, terminals } = createHarness();
		const id = 'local-race';
		terminals.sessions[id] = { metadata: terminalMetadata(id), attachmentState: 'detached' };
		await coordinator.openTerminalSession(id, 'window-main');
		const reconciling = coordinator.reconcileTerminals([id], {
			executorId: 'local',
			deriveLauncher: false,
		});
		delete terminals.sessions[id];
		await reconciling;
		expect(layout.surface(terminalSurfaceId(id))).toBeNull();
		expect(layout.snapshot.unplacedTerminalIds).not.toContain(id);
	});

	it('releases frame metadata when inventory reconciliation permanently removes a terminal', async () => {
		const frames = new SurfaceFrameRegistry();
		const { coordinator, terminals, layout } = createHarness({ surfaceFrames: frames });
		const id = 'removed-terminal';
		const surfaceId = terminalSurfaceId(id);
		terminals.sessions[id] = { metadata: terminalMetadata(id), attachmentState: 'attached' };
		const opening = coordinator.openTerminalSession(id, 'window-main');
		await vi.waitFor(() => expect(coordinator.frameVersion(surfaceId)).toBe(1));
		frames.register(surfaceId, 'window-main', {
			element: document.createElement('div'),
			attachRetainedRenderer: () => {
				throw new Error('Renderer unavailable');
			},
			focusPrimary: vi.fn(),
		});
		await opening;
		expect(coordinator.attachmentErrors[surfaceId]).toBe('Renderer unavailable');
		await coordinator.reconcileTerminals([], { deriveLauncher: false });
		expect(layout.surface(surfaceId)).toBeNull();
		expect(coordinator.frameVersion(surfaceId)).toBe(0);
		expect(coordinator.attachmentErrors[surfaceId]).toBeUndefined();
		expect(frames.focus(surfaceId, 'window-main')).toBe(false);
	});

	it('retains frame metadata when a terminal is hidden but remains in the inventory', async () => {
		const frames = new SurfaceFrameRegistry();
		const release = vi.spyOn(frames, 'release');
		const { coordinator, terminals, layout } = createHarness({ surfaceFrames: frames });
		const id = 'hidden-terminal';
		const surfaceId = terminalSurfaceId(id);
		terminals.sessions[id] = { metadata: terminalMetadata(id), attachmentState: 'attached' };
		try {
			const opening = coordinator.openTerminalSession(id, 'window-main');
			await vi.waitFor(() => expect(coordinator.frameVersion(surfaceId)).toBe(1));
			frames.register(surfaceId, 'window-main', {
				element: document.createElement('div'),
				attachRetainedRenderer: () => {
					throw new Error('Renderer unavailable');
				},
				focusPrimary: vi.fn(),
			});
			await opening;
			await coordinator.focusSurface(CANONICAL_CHAT_SURFACE_ID);
			await coordinator.reconcileTerminals([id], { deriveLauncher: false });
			expect(layout.surface(surfaceId)).not.toBeNull();
			expect(windowTabs(layout.snapshot, 'window-main').activeId).toBe(CANONICAL_CHAT_SURFACE_ID);
			expect(coordinator.frameVersion(surfaceId)).toBe(1);
			expect(coordinator.attachmentErrors[surfaceId]).toBe('Renderer unavailable');
			expect(frames.focus(surfaceId, 'window-main')).toBe(true);
			expect(release).not.toHaveBeenCalledWith(surfaceId);
		} finally {
			frames.destroy();
		}
	});

	it('returns to an inactive Chat when mobile terminal reconciliation removes the active tab', async () => {
		const { coordinator, layout, terminals } = createHarness();
		const terminalId = 'mobile-active';
		const surfaceId = terminalSurfaceId(terminalId);
		terminals.sessions[terminalId] = {
			metadata: terminalMetadata(terminalId),
			attachmentState: 'attached',
		};
		await coordinator.openTerminalSession(terminalId, 'window-main');
		await coordinator.focusSurface(surfaceId);
		await coordinator.enterMobilePresentation();

		expect(layout.snapshot.mobileActiveSurfaceId).toBe(surfaceId);
		await coordinator.reconcileTerminals([], { deriveLauncher: false });

		expect(layout.surface(surfaceId)).toBeNull();
		expect(layout.snapshot.mobileActiveSurfaceId).toBe(CANONICAL_CHAT_SURFACE_ID);
	});

	it('reuses the launcher Create request ID after an indeterminate response', async () => {
		const { coordinator, terminals, layout } = createHarness({ includePortableTabs: false });
		await coordinator.reconcileTerminals([], { deriveLauncher: true });
		const requestIds: string[] = [];
		terminals.create
			.mockImplementationOnce(async (_directory: string | null, requestId: string) => {
				requestIds.push(requestId);
				terminals.pendingCreates[requestId] = { requestedInitialWorkingDirectory: _directory, executorId: 'local' };
				throw new Error('network lost');
			})
			.mockImplementationOnce(async (_directory: string | null, requestId: string) => {
				requestIds.push(requestId);
				delete terminals.pendingCreates[requestId];
				return 'terminal-recovered';
			});

		await expect(coordinator.activateTerminalLauncher('window-main')).rejects.toThrow(
			'network lost',
		);
		await expect(coordinator.activateTerminalLauncher('window-main')).resolves.toBeUndefined();

		expect(requestIds[1]).toBe(requestIds[0]);
		expect(windowTabs(layout.snapshot, 'window-main').order).toContain(
			terminalSurfaceId('terminal-recovered'),
		);
	});

	it('uses a distinct request ID for each concurrent New Terminal action', async () => {
		const { coordinator, terminals, layout } = createHarness();
		const requestIds: string[] = [];
		terminals.create.mockImplementation(async (_directory: string | null, requestId: string) => {
			requestIds.push(requestId);
			return `terminal-${requestIds.length}`;
		});

		await Promise.all([
			coordinator.createTerminal('window-main'),
			coordinator.createTerminal('window-main'),
		]);

		expect(new Set(requestIds).size).toBe(2);
		expect(windowTabs(layout.snapshot, 'window-main').order).toContain(
			terminalSurfaceId('terminal-1'),
		);
		expect(windowTabs(layout.snapshot, 'window-main').order).toContain(
			terminalSurfaceId('terminal-2'),
		);
	});

	it('coalesces a keyed terminal create while project resolution is pending', async () => {
		const target = {
			kind: 'chat' as const,
			chatId: 'chat-1',
			projectPath: '/workspace',
		};
		const projectReady = Promise.withResolvers<void>();
		let snapshot: ProjectResolutionSnapshot = { kind: 'resolving' };
		const lease = {
			target,
			get snapshot() {
				return snapshot;
			},
			resolve: vi.fn(async () => {
				await projectReady.promise;
				snapshot = { kind: 'available', effectiveProjectKey: '/workspace' };
			}),
			retry: vi.fn(),
			release: vi.fn(),
		} satisfies ProjectResolutionLease;
		const projectResolution = { retain: vi.fn(() => lease) } satisfies ProjectResolver;
		const { coordinator, terminals, layout } = createHarness({
			currentProjectTarget: target,
			projectResolution,
		});
		terminals.create.mockResolvedValue('terminal-coalesced');

		const first = coordinator.createTerminal('window-main', 'workspace-window:window-main');
		const second = coordinator.createTerminal('window-main', 'workspace-window:window-main');
		await vi.waitFor(() => expect(lease.resolve).toHaveBeenCalledOnce());
		expect(projectResolution.retain).toHaveBeenCalledOnce();
		expect(terminals.create).not.toHaveBeenCalled();

		projectReady.resolve();
		await expect(Promise.all([first, second])).resolves.toEqual([
			'terminal-coalesced',
			'terminal-coalesced',
		]);

		expect(terminals.create).toHaveBeenCalledOnce();
		expect(lease.release).toHaveBeenCalledOnce();
		expect(windowTabs(layout.snapshot, 'window-main').order).toContain(
			terminalSurfaceId('terminal-coalesced'),
		);
	});

	it('retries an ambiguous terminal create with its captured project path', async () => {
		const target = {
			kind: 'chat' as const,
			chatId: 'chat-1',
			projectPath: '/workspace/project-a',
		};
		const lease = {
			target,
			snapshot: {
				kind: 'available' as const,
				effectiveProjectKey: '/workspace/project-a',
			},
			resolve: vi
				.fn()
				.mockResolvedValueOnce(undefined)
				.mockRejectedValueOnce(new Error('unavailable')),
			retry: vi.fn(),
			release: vi.fn(),
		} satisfies ProjectResolutionLease;
		const projectResolution = { retain: vi.fn(() => lease) } satisfies ProjectResolver;
		const { coordinator, terminals } = createHarness({
			currentProjectTarget: target,
			projectResolution,
		});
		const requests: Array<{ projectPath: string | null; requestId: string }> = [];
		terminals.create
			.mockImplementationOnce(async (projectPath: string | null, requestId: string) => {
				requests.push({ projectPath, requestId });
				terminals.pendingCreates[requestId] = {
					requestedInitialWorkingDirectory: projectPath,
					executorId: 'local',
				};
				throw new TypeError('Lost terminal response');
			})
			.mockImplementationOnce(async (projectPath: string | null, requestId: string) => {
				requests.push({ projectPath, requestId });
				delete terminals.pendingCreates[requestId];
				return 'terminal-recovered';
			});

		await expect(
			coordinator.createTerminal('window-main', 'workspace-window:window-main'),
		).rejects.toThrow('Lost terminal response');
		await expect(
			coordinator.createTerminal('window-main', 'workspace-window:window-main'),
		).resolves.toBe('terminal-recovered');

		expect(requests).toEqual([
			{ projectPath: '/workspace/project-a', requestId: requests[0]?.requestId },
			{ projectPath: '/workspace/project-a', requestId: requests[0]?.requestId },
		]);
		expect(projectResolution.retain).toHaveBeenCalledOnce();
		expect(lease.resolve).toHaveBeenCalledOnce();
	});

	it.each(['current window', 'new window'] as const)(
		'keeps a terminal session when its %s surface closes before presentation settles',
		async (destination) => {
			const frames = new SurfaceFrameRegistry();
			const { coordinator, terminals, layout } = createHarness({ surfaceFrames: frames });
			const terminalId = `terminal-close-during-create-${destination.replace(' ', '-')}`;
			const surfaceId = terminalSurfaceId(terminalId);
			terminals.create.mockImplementation(async () => {
				terminals.sessions[terminalId] = {
					metadata: terminalMetadata(terminalId),
					attachmentState: 'attached',
				};
				return terminalId;
			});

			const creating =
				destination === 'current window'
					? coordinator.createTerminal('window-main')
					: coordinator.createTerminalInNewWindow('window-main');
			await vi.waitFor(() => expect(layout.surface(surfaceId)).not.toBeNull());

			await expect(Promise.all([creating, coordinator.closeSurface(surfaceId)])).resolves.toEqual([
				terminalId,
				true,
			]);

			expect(terminals.requestTermination).not.toHaveBeenCalled();
			expect(terminals.disposeTerminatedSession).not.toHaveBeenCalled();
			expect(terminals.sessions[terminalId]).toBeTruthy();
			expect(layout.surface(surfaceId)).toBeNull();
			expect(layout.snapshot.unplacedTerminalIds).toContain(terminalId);
		},
	);

	it.each(['current window', 'new window'] as const)(
		'does not re-present a %s terminal closed during an unchanged publication',
		async (destination) => {
			const terminalId = `terminal-close-during-unchanged-publication-${destination.replace(' ', '-')}`;
			const surfaceId = terminalSurfaceId(terminalId);
			let coordinator: WorkspaceCoordinator | null = null;
			let closeOnPublish = false;
			let closing: Promise<boolean> | null = null;
			const presentSurface = vi.spyOn(WorkspacePresentationController.prototype, 'presentSurface');
			try {
				const harness = createHarness({
					onLayoutChanged: (snapshot) => {
						if (!closeOnPublish || !snapshot.surfaces[surfaceId] || !coordinator) return;
						closeOnPublish = false;
						closing = coordinator.closeSurface(surfaceId);
					},
				});
				coordinator = harness.coordinator;
				const { layout, terminals } = harness;
				terminals.sessions[terminalId] = {
					metadata: terminalMetadata(terminalId),
					attachmentState: 'attached',
				};
				await coordinator.openTerminalSession(terminalId, 'window-main');
				if (destination === 'current window') {
					await coordinator.enterWindowFullscreen('window-main');
				}
				presentSurface.mockClear();
				terminals.create.mockResolvedValue(terminalId);
				closeOnPublish = true;

				const creating =
					destination === 'current window'
						? coordinator.createTerminal('window-main', 'terminal-retry')
						: coordinator.createTerminalInNewWindow('window-main', 'terminal-retry');
				await expect(creating).resolves.toBe(terminalId);
				await expect(closing).resolves.toBe(true);

				expect(layout.surface(surfaceId)).toBeNull();
				expect(layout.snapshot.unplacedTerminalIds).toContain(terminalId);
				expect(presentSurface).not.toHaveBeenCalledWith(surfaceId);
				expect(coordinator.lastFocusedSurfaceId).toBe(CANONICAL_CHAT_SURFACE_ID);
			} finally {
				presentSurface.mockRestore();
			}
		},
	);

	it('removes the launcher when New Terminal is invoked elsewhere without recording dismissal', async () => {
		const onTerminalLauncherDismissed = vi.fn();
		const { coordinator, terminals, layout } = createHarness({
			onTerminalLauncherDismissed,
			includePortableTabs: false,
		});
		await coordinator.reconcileTerminals([], { deriveLauncher: true });
		await coordinator.openSingleton('git-history');
		const historyWindowId = windowIdOfSurface(
			layout.snapshot.desktopRoot,
			'singleton:git-history',
		)!;
		terminals.create.mockResolvedValue('terminal-other-window');

		await coordinator.createTerminal(historyWindowId);

		expect(layout.surface('terminal-launcher')).toBeNull();
		expect(windowTabs(layout.snapshot, historyWindowId).order).toContain(
			terminalSurfaceId('terminal-other-window'),
		);
		expect(onTerminalLauncherDismissed).not.toHaveBeenCalled();
	});

	it('honors the requested window when reconciliation places a terminal during creation', async () => {
		const creation = Promise.withResolvers<string>();
		const { coordinator, terminals, layout } = createHarness();
		await coordinator.openSingleton('git-history');
		const historyWindowId = windowIdOfSurface(
			layout.snapshot.desktopRoot,
			'singleton:git-history',
		)!;
		terminals.create.mockReturnValue(creation.promise);

		const opening = coordinator.createTerminal(
			historyWindowId,
			`workspace-window-titlebar:${historyWindowId}`,
		);
		await vi.waitFor(() => expect(terminals.create).toHaveBeenCalledOnce());
		await coordinator.handleTerminalSessionTerminated('terminal-race').catch(() => undefined);
		creation.resolve('terminal-race');
		await opening;

		expect(windowTabs(layout.snapshot, historyWindowId).order).toContain(
			terminalSurfaceId('terminal-race'),
		);
		expect(windowTabs(layout.snapshot, historyWindowId).activeId).toBe(
			terminalSurfaceId('terminal-race'),
		);
	});

	it('falls back when a terminal destination collapses during creation', async () => {
		const creation = Promise.withResolvers<string>();
		const { coordinator, terminals, layout } = createHarness();
		await coordinator.openSingleton('git-history');
		const historyWindowId = windowIdOfSurface(
			layout.snapshot.desktopRoot,
			'singleton:git-history',
		)!;
		terminals.create.mockReturnValue(creation.promise);

		const opening = coordinator.createTerminal(historyWindowId);
		await vi.waitFor(() => expect(terminals.create).toHaveBeenCalledOnce());
		await coordinator.closeSurface('singleton:git-history');
		creation.resolve('terminal-stale-window');
		await opening;

		expect(
			windowIdOfSurface(layout.snapshot.desktopRoot, terminalSurfaceId('terminal-stale-window')),
		).toBe('window-main');
	});

	it('does not create desktop window topology when a New Terminal crosses into mobile', async () => {
		const creation = Promise.withResolvers<string>();
		const { coordinator, terminals, layout } = createHarness();
		terminals.create.mockReturnValue(creation.promise);

		const opening = coordinator.createTerminalInNewWindow('window-main');
		await vi.waitFor(() => expect(terminals.create).toHaveBeenCalledOnce());
		await coordinator.enterMobilePresentation();
		creation.resolve('terminal-mobile-transition');
		await opening;

		const surfaceId = terminalSurfaceId('terminal-mobile-transition');
		expect(windowCountOf(layout.snapshot)).toBe(2);
		expect(windowIdOfSurface(layout.snapshot.desktopRoot, surfaceId)).toBe('window-main');
		expect(layout.snapshot.mobileActiveSurfaceId).toBe(surfaceId);
	});

	it('terminates a newly created terminal when its placement cannot publish', async () => {
		const { coordinator, terminals, layout } = createHarness({ failLayoutPublishAt: 1 });
		terminals.create.mockResolvedValue('terminal-unplaced');

		await expect(coordinator.createTerminal('window-main')).rejects.toThrow(
			'layout publication failed',
		);

		expect(terminals.requestTermination).toHaveBeenCalledWith(
			'terminal-unplaced',
			expect.any(String),
		);
		expect(terminals.disposeTerminatedSession).toHaveBeenCalledWith('terminal-unplaced');
		expect(layout.surface(terminalSurfaceId('terminal-unplaced'))).toBeNull();
	});

	it('keeps the launcher and terminates its terminal when replacement cannot publish', async () => {
		const { coordinator, terminals, layout } = createHarness({
			failLayoutPublishAt: 2,
			includePortableTabs: false,
		});
		await coordinator.reconcileTerminals([], { deriveLauncher: true });
		terminals.create.mockResolvedValue('terminal-unplaced');

		await expect(coordinator.activateTerminalLauncher('window-main')).rejects.toThrow(
			'layout publication failed',
		);

		expect(windowTabs(layout.snapshot, 'window-main').order).toContain('terminal-launcher');
		expect(layout.surface(terminalSurfaceId('terminal-unplaced'))).toBeNull();
		expect(terminals.requestTermination).toHaveBeenCalledWith(
			'terminal-unplaced',
			expect.any(String),
		);
		expect(terminals.disposeTerminatedSession).toHaveBeenCalledWith('terminal-unplaced');
	});

	it('keeps the launcher reserved until a created terminal replaces it', async () => {
		const creation = Promise.withResolvers<string>();
		const { coordinator, terminals, layout } = createHarness({ includePortableTabs: false });
		await coordinator.reconcileTerminals([], { deriveLauncher: true });
		terminals.create.mockImplementation(() => creation.promise);

		const activation = coordinator.activateTerminalLauncher('window-main');
		await Promise.resolve();
		await coordinator.activateTerminalLauncher('window-main');
		await coordinator.reconcileTerminals(['terminal-race'], { deriveLauncher: true });

		expect(terminals.create).toHaveBeenCalledOnce();
		expect(windowTabs(layout.snapshot, 'window-main').order).toContain('terminal-launcher');

		creation.resolve('terminal-race');
		await activation;

		expect(windowTabs(layout.snapshot, 'window-main').order).not.toContain('terminal-launcher');
		expect(windowTabs(layout.snapshot, 'window-main').order).toContain(
			terminalSurfaceId('terminal-race'),
		);
		expect(windowTabs(layout.snapshot, 'window-main').activeId).toBe(
			terminalSurfaceId('terminal-race'),
		);
	});

	it('reuses a Terminate request ID after an indeterminate response', async () => {
		const requestIds: string[] = [];
		const terminate = vi
			.fn()
			.mockImplementationOnce(async (_terminalId: string, requestId: string) => {
				requestIds.push(requestId);
				throw new TypeError('network lost');
			})
			.mockImplementationOnce(async (_terminalId: string, requestId: string) => {
				requestIds.push(requestId);
			});
		const { coordinator, terminals, layout } = createHarness({ terminate });
		const terminalId = 'terminal-1';
		terminals.sessions[terminalId] = {
			metadata: { ...terminalMetadata(terminalId), processStatus: 'exited' },
			attachmentState: 'detached',
		};
		await coordinator.openTerminalSession(terminalId, 'window-main');
		const surfaceId = terminalSurfaceId(terminalId);

		await expect(coordinator.terminateTerminalSession(terminalId)).rejects.toThrow('network lost');
		expect(layout.surface(surfaceId)).not.toBeNull();
		await expect(coordinator.terminateTerminalSession(terminalId)).resolves.toBe(true);

		expect(requestIds[1]).toBe(requestIds[0]);
		expect(layout.surface(surfaceId)).toBeNull();
	});

	it('removes a remotely terminated terminal surface without another terminate request', async () => {
		const { coordinator, terminals, layout } = createHarness();
		const terminalId = 'terminal-remote';
		terminals.sessions[terminalId] = {
			metadata: terminalMetadata(terminalId),
			attachmentState: 'attached',
		};
		const surfaceId = terminalSurfaceId(terminalId);
		await coordinator.openSingleton('git-history');
		const historyWindowId = windowIdOfSurface(
			layout.snapshot.desktopRoot,
			'singleton:git-history',
		)!;
		await coordinator.openTerminalSession(terminalId, historyWindowId);

		await coordinator.handleTerminalSessionTerminated(terminalId);

		expect(layout.surface(surfaceId)).toBeNull();
		expect(terminals.requestTermination).not.toHaveBeenCalled();
	});

	it('removes and disposes a terminated terminal when renderer deactivation fails', async () => {
		const frames = new SurfaceFrameRegistry();
		const prepareRendererTransfer = vi.fn(() => {
			throw new Error('renderer parking failed');
		});
		const { coordinator, terminals, layout } = createHarness({
			surfaceFrames: frames,
			terminalPrepareRendererTransfer: prepareRendererTransfer,
		});
		const terminalId = 'terminal-destroyed';
		terminals.sessions[terminalId] = {
			metadata: { ...terminalMetadata(terminalId), processStatus: 'exited' },
			attachmentState: 'detached',
		};
		const surfaceId = terminalSurfaceId(terminalId);
		const opening = coordinator.openTerminalSession(terminalId, 'window-main');
		await vi.waitFor(() =>
			expect(windowTabs(layout.snapshot, 'window-main').activeId).toBe(surfaceId),
		);
		frames.register(surfaceId, 'window-main', {
			element: document.createElement('div'),
			attachRetainedRenderer: vi.fn(),
			focusPrimary: vi.fn(),
		});
		await opening;

		await expect(coordinator.terminateTerminalSession(terminalId)).resolves.toBe(true);

		expect(prepareRendererTransfer).toHaveBeenCalledWith(terminalId);
		expect(layout.surface(surfaceId)).toBeNull();
		expect(terminals.disposeTerminatedSession).toHaveBeenCalledWith(terminalId);
	});

	it('removes and disposes a terminated terminal when layout persistence fails', async () => {
		const onLayoutChanged = vi.fn();
		const { coordinator, terminals, layout } = createHarness({ onLayoutChanged });
		const terminalId = 'terminal-persistence-failure';
		terminals.sessions[terminalId] = {
			metadata: { ...terminalMetadata(terminalId), processStatus: 'exited' },
			attachmentState: 'detached',
		};
		const surfaceId = terminalSurfaceId(terminalId);
		await coordinator.openTerminalSession(terminalId, 'window-main');
		onLayoutChanged.mockImplementation(() => {
			throw new Error('storage unavailable');
		});

		await expect(coordinator.terminateTerminalSession(terminalId)).resolves.toBe(true);

		expect(layout.surface(surfaceId)).toBeNull();
		expect(terminals.disposeTerminatedSession).toHaveBeenCalledWith(terminalId);
	});

	it('transfers a dialog renderer through mobile and back to the dialog frame', async () => {
		const frames = new SurfaceFrameRegistry();
		const editor = { prepareRendererTransfer: vi.fn() };
		const { coordinator, layout, appShell } = createHarness({
			surfaceFrames: frames,
			fileEditor: editor,
		});
		const surfaceId = fileSurfaceId('dialog');
		const open = coordinator.placeFileSession('dialog', { type: 'dialog' });
		await vi.waitFor(() => expect(layout.snapshot.dialogFileSurfaceId).toBe(surfaceId));
		frames.register(surfaceId, 'dialog', {
			element: document.createElement('div'),
			attachRetainedRenderer: vi.fn(),
			focusPrimary: vi.fn(),
		});
		await open;

		appShell.isMobile = true;
		const enter = coordinator.enterMobilePresentation();
		await vi.waitFor(() => expect(layout.snapshot.mobileActiveSurfaceId).toBe(surfaceId));
		const attachMobile = vi.fn();
		frames.register(surfaceId, 'mobile', {
			element: document.createElement('div'),
			attachRetainedRenderer: attachMobile,
			focusPrimary: vi.fn(),
		});
		await enter;

		appShell.isMobile = false;
		const exit = coordinator.exitMobilePresentation();
		await vi.waitFor(() => expect(coordinator.frameVersion(surfaceId)).toBe(3));
		const attachDialog = vi.fn();
		frames.register(surfaceId, 'dialog', {
			element: document.createElement('div'),
			attachRetainedRenderer: attachDialog,
			focusPrimary: vi.fn(),
		});
		frames.register('singleton:files', 'window-files', {
			element: document.createElement('div'),
			attachRetainedRenderer: vi.fn(),
			focusPrimary: vi.fn(),
		});
		await exit;

		expect(editor.prepareRendererTransfer).toHaveBeenCalledTimes(2);
		expect(attachMobile).toHaveBeenCalledOnce();
		expect(attachDialog).toHaveBeenCalledOnce();
	});
});
describe('space-aware generic placement', () => {
	const onlyBelow: WorkspaceSplitAdmissionResolver = (_snapshot, { edge }) =>
		edge === 'bottom' ? { allowed: true } : { allowed: false, reason: 'too-small' };

	it('opens a singleton below when the anchor is too narrow to split right', async () => {
		const { coordinator, layout } = createHarness({
			includePortableTabs: false,
			resolveSplitAdmission: onlyBelow,
		});
		await coordinator.openSingleton('git');
		const root = layout.snapshot.desktopRoot;
		expect(root.type).toBe('partition');
		if (root.type !== 'partition') throw new Error('Expected partition');
		const column = root.children[0];
		expect(column.type).toBe('partition');
		if (column.type !== 'partition') throw new Error('Expected nested partition');
		expect(column.direction).toBe('vertical');
		expect(column.children[1].type).toBe('window');
	});

	it.each(['too-small', 'resource-ceiling', 'fullscreen'] as const)(
		'opens a singleton as a tab on %s without changing the window count',
		async (reason) => {
			const { coordinator, layout } = createHarness({
				includePortableTabs: false,
				resolveSplitAdmission: () => ({ allowed: false, reason }),
			});
			const count = windowCountOf(layout.snapshot);
			await coordinator.openSingleton('git');
			expect(windowCountOf(layout.snapshot)).toBe(count);
			expect(layout.surface('singleton:git')).not.toBeNull();
			await coordinator.openSingleton('git');
			expect(windowCountOf(layout.snapshot)).toBe(count);
		},
	);

	it('places configured new-window files below the anchor when right is unavailable', async () => {
		const { coordinator, layout } = createHarness({ resolveSplitAdmission: onlyBelow });
		await coordinator.placeFileSession('file-direction', {
			type: 'new-window',
			anchorWindowId: 'window-main',
		});
		expect(windowCountOf(layout.snapshot)).toBe(3);
		expect(
			windowIdOfSurface(layout.snapshot.desktopRoot, fileSurfaceId('file-direction')),
		).not.toBe('window-main');
	});

	it('places a new terminal below the anchor when right is unavailable', async () => {
		const { coordinator, layout } = createHarness({ resolveSplitAdmission: onlyBelow });
		const terminalId = await coordinator.createTerminalInNewWindow('window-main');
		expect(windowCountOf(layout.snapshot)).toBe(3);
		expect(windowIdOfSurface(layout.snapshot.desktopRoot, terminalSurfaceId(terminalId))).not.toBe(
			'window-main',
		);
	});
});
describe('generic terminal creation', () => {
	it('creates one terminal tab when splitting is denied', async () => {
		const { coordinator, layout, terminals } = createHarness({
			resolveSplitAdmission: () => ({ allowed: false, reason: 'too-small' }),
		});
		const terminalId = await coordinator.createTerminalInAvailableSpace('generic-terminal');
		expect(terminals.create).toHaveBeenCalledOnce();
		expect(windowCountOf(layout.snapshot)).toBe(2);
		expect(windowIdOfSurface(layout.snapshot.desktopRoot, terminalSurfaceId(terminalId))).toBe(
			'window-main',
		);
	});
	it('does not turn genuine terminal failures into another creation attempt', async () => {
		const { coordinator, terminals } = createHarness();
		terminals.create.mockRejectedValue(new Error('Terminal unavailable'));
		await expect(coordinator.createTerminalInAvailableSpace()).rejects.toThrow(
			'Terminal unavailable',
		);
		expect(terminals.create).toHaveBeenCalledOnce();
	});
});

describe('live workflow draft close guards', () => {
	async function setup(
		windowId: WorkspaceWindowId = 'window-files',
		canvas?: Pick<CanvasController, 'prepareClose'>,
	) {
		const { workspace: workflows, deps } = workflowWorkspaceHarness();
		workflows.setOwner('owner');
		const harness = createHarness({ workflows, canvas });
		const first = workflows.createDraft();
		const second = workflows.createDraft();
		for (const draft of [first, second]) {
			await harness.coordinator.openWorkflowSurface(workflowEditorSurface(draft.id), windowId);
		}
		const save = deps.draftStorage.write;
		const write = vi.spyOn(deps.draftStorage, 'write').mockImplementation((draft, expected) =>
			draft.draftId === first.id || draft.draftId === second.id ? 'failed' : save(draft, expected),
		);
		first.setTitle('Alpha');
		second.setTitle('Beta');
		return { ...harness, workflows, deps, first, second, write };
	}

	it.each(['tabs', 'windows', 'window'])(
		'guards a manifest captured during the second prompt when closing %s',
		async (kind) => {
			const windowId = kind === 'tabs' ? 'window-main' : 'window-files';
			const { workflows, deps, coordinator, layout, second, write } = await setup(windowId);
			const capture = Promise.withResolvers<WorkflowCaptureResponse>();
			deps.manifest = {
				documents: () => [],
				resolveRoot: async () => '/project',
				capture: () => capture.promise,
			};
			const third = workflows.createManifestDraft({
				executorId: 'local',
				projectPath: '/project',
				entry: 'workflow.py',
				helpers: [],
			});
			const editor = workflowEditorSurface(third.id);
			await coordinator.openWorkflowSurface(editor, windowId);
			third.persistNow();
			write.mockReturnValue('failed');
			expect(workflows.needsCloseConfirmation(editor)).toBe(false);
			const { revision } = layout;
			const closing =
				kind === 'tabs'
					? coordinator.closeOtherTabs(windowId, CANONICAL_CHAT_SURFACE_ID)
					: kind === 'window'
						? coordinator.closeWindow(windowId)
						: coordinator.closeOtherWindows('window-main');
			coordinator.resolveCloseGuard(true);
			await vi.waitFor(() =>
				expect(coordinator.closeGuardRequest?.surfaceId).toBe(workflowEditorSurface(second.id).id),
			);
			capture.resolve({
				executorId: 'local',
				rootPath: '/project',
				bundleDigest: 'sha256:synthetic',
				bundle: {
					semanticsVersion: WORKFLOW_SEMANTICS,
					entry: 'workflow.py',
					files: { 'workflow.py': 'captured' },
				},
				files: [{ path: 'workflow.py', revision: 'revision', origin: 'file' }],
			});
			await vi.waitFor(() => expect(third.persistFailed).toBe(true));
			coordinator.resolveCloseGuard(true);
			await vi.waitFor(() => expect(coordinator.closeGuardRequest?.surfaceId).toBe(editor.id));
			coordinator.resolveCloseGuard(false);
			expect(await closing).toBe(false);
			expect(layout.revision).toBe(revision);
			expect(workflows.draft(third.id)).toBe(third);
			workflows.destroy();
		},
	);

	it.each(['saved', 'removed'])('skips a second draft that was %s', async (change) => {
		const { coordinator, workflows, second, write } = await setup();
		const closing = coordinator.closeWindow('window-files');
		if (change === 'saved') write.mockRestore();
		else workflows.disposeSurface(workflowEditorSurface(second.id));
		coordinator.resolveCloseGuard(true);
		expect(await closing).toBe(true);
		expect(coordinator.closeGuardRequest).toBeNull();
		workflows.destroy();
	});

	it.each(['decline', 'throw'])('releases the canvas and reservations on %s', async (outcome) => {
		const admission = Promise.withResolvers<(() => void) | null>();
		const release = vi.fn();
		const { coordinator, workflows, first, layout } = await setup('window-files', {
			prepareClose: () => admission.promise,
		});
		await coordinator.openSingletonAsTab('chat-canvas', 'window-files');
		const check = vi.spyOn(workflows, 'needsCloseConfirmation');
		const dispose = vi.spyOn(workflows, 'disposeSurface');
		const { revision } = layout;
		const closing = coordinator.closeWindow('window-files');
		expect(check).not.toHaveBeenCalled();
		if (outcome === 'throw') {
			check.mockImplementationOnce(() => {
				throw new Error('save failed');
			});
		}
		admission.resolve(release);
		if (outcome === 'throw') await expect(closing).rejects.toThrow('save failed');
		else {
			await vi.waitFor(() => expect(coordinator.closeGuardRequest).not.toBeNull());
			coordinator.resolveCloseGuard(false);
			expect(await closing).toBe(false);
		}
		expect(check).toHaveBeenCalledOnce();
		expect(release).toHaveBeenCalledOnce();
		expect(dispose).not.toHaveBeenCalled();
		expect(layout.revision).toBe(revision);
		expect(coordinator.isSurfaceCloseBlocked(workflowEditorSurface(first.id).id)).toBe(false);
		expect(coordinator.isWindowCloseBlocked('window-files')).toBe(false);
		workflows.destroy();
	});

	it('rejects approval for a replaced session with identical draft content', async () => {
		const { coordinator, workflows, first, layout } = await setup();
		const { revision } = layout;
		const closing = coordinator.closeWindow('window-files');
		coordinator.resolveCloseGuard(true);
		await vi.waitFor(() => expect(coordinator.closeGuardRequest).not.toBeNull());
		workflows.disposeSurface(workflowEditorSurface(first.id));
		const replacement = workflows.openDraft(first.id);
		replacement?.setTitle('Alpha');
		expect(replacement?.record()).toEqual(first.record());
		coordinator.resolveCloseGuard(true);
		expect(await closing).toBe(false);
		expect(layout.revision).toBe(revision);
		expect(workflows.draft(first.id)).toBe(replacement);
		workflows.destroy();
	});

	it('distinguishes untitled editors by position', async () => {
		const { coordinator, workflows, first, second } = await setup();
		first.setTitle(' ');
		second.setTitle(' ');
		const closing = coordinator.closeWindow('window-files');
		expect(coordinator.closeGuardRequest?.title).toContain('Untitled workflow');
		expect(coordinator.closeGuardRequest?.positionLabel).toBe('Editor 1 of 2');
		coordinator.resolveCloseGuard(true);
		await vi.waitFor(() =>
			expect(coordinator.closeGuardRequest?.positionLabel).toBe('Editor 2 of 2'),
		);
		expect(coordinator.closeGuardRequest?.title).toContain('Untitled workflow');
		coordinator.resolveCloseGuard(false);
		expect(await closing).toBe(false);
		workflows.destroy();
	});

	it('rejects a changed approval at publication after file preparation', async () => {
		const { coordinator, workflows, first, files, layout } = await setup();
		await coordinator.placeFileSession('file', { type: 'window', windowId: 'window-files' });
		const release = vi.fn();
		files.prepareDestructiveViews.mockImplementationOnce(async () => {
			first.setTitle('Changed');
			return release;
		});
		const { revision } = layout;
		const closing = coordinator.closeWindow('window-files');
		coordinator.resolveCloseGuard(true);
		await vi.waitFor(() => expect(coordinator.closeGuardRequest).not.toBeNull());
		coordinator.resolveCloseGuard(true);
		expect(await closing).toBe(false);
		expect(layout.revision).toBe(revision);
		expect(workflows.draft(first.id)).toBe(first);
		expect(release).toHaveBeenCalledOnce();
		workflows.destroy();
	});

	it('bounds duplicate long names separately from the editor position', async () => {
		const { coordinator, transientLayers, workflows, first, second } = await setup();
		const name = 'X'.repeat(160);
		first.setTitle(name);
		second.setTitle(name);
		const ui = render(CloseGuardHost, { coordinator, transientLayers });
		const closing = coordinator.closeWindow('window-files');
		for (const position of [1, 2]) {
			const label = `Editor ${position} of 2`;
			const dialog = await ui.findByRole('dialog', { name: `Discard “${name}”? ${label}` });
			const title = ui.getByText(`Discard “${name}”?`);
			expect(title.classList.contains('[overflow-wrap:anywhere]')).toBe(true);
			expect(title.classList.contains('max-h-24')).toBe(true);
			expect(title.classList.contains('overflow-y-auto')).toBe(true);
			expect(title.nextElementSibling?.textContent).toBe(label);
			expect(dialog.scrollLeft).toBe(0);
			ui.getByRole('button', { name: position === 1 ? 'Discard draft' : 'Cancel' }).click();
		}
		expect(await closing).toBe(false);
		ui.unmount();
		workflows.destroy();
	});

	it('names each discard, refocuses Cancel and ignores stale activation', async () => {
		const { coordinator, transientLayers, workflows } = await setup();
		const ui = render(CloseGuardHost, { coordinator, transientLayers });
		const closing = coordinator.closeWindow('window-files');
		const first = await ui.findByRole('dialog', { name: /Alpha.*1 of 2/ });
		const discard = ui.getByRole('button', { name: 'Discard draft' });
		await vi.waitFor(() =>
			expect(document.activeElement).toBe(ui.getByRole('button', { name: 'Cancel' })),
		);
		discard.focus();
		discard.click();
		const second = await ui.findByRole('dialog', { name: /Beta.*2 of 2/ });
		expect(second).not.toBe(first);
		const cancel = ui.getByRole('button', { name: 'Cancel' });
		await vi.waitFor(() => expect(document.activeElement).toBe(cancel));
		discard.click();
		ui.getByRole('button', { name: 'Discard draft' }).dispatchEvent(
			new MouseEvent('click', { bubbles: true, detail: 2 }),
		);
		await tick();
		expect(coordinator.closeGuardRequest?.title).toContain('Beta');
		cancel.click();
		expect(await closing).toBe(false);
		ui.unmount();
		workflows.destroy();
	});
});

describe.each(['tabs', 'windows'])('closing other %s with workflow drafts', (kind) => {
	it.each([false, true])('respects the second discard decision (%s)', async (accepted) => {
		const drafts = ['first', 'saved', 'second'].map(workflowEditorSurface);
		const disposeSurface = vi.fn();
		const { coordinator, layout } = createHarness({
			workflows: {
				needsCloseConfirmation: (surface) => surface.id !== drafts[1].id,
				captureDraftClose: (displayName) => ({ displayName, isCurrent: () => true }),
				disposeSurface,
				reconcileRunSessions: () => {},
				draft: () => null,
				run: () => null,
			},
		});
		const windowId = kind === 'tabs' ? 'window-main' : 'window-files';
		for (const draft of drafts) await coordinator.openWorkflowSurface(draft, windowId);
		const { snapshot, revision } = layout;
		const closing =
			kind === 'tabs'
				? coordinator.closeOtherTabs('window-main', CANONICAL_CHAT_SURFACE_ID)
				: coordinator.closeOtherWindows('window-main');
		expect(coordinator.closeGuardRequest?.surfaceId).toBe(drafts[0].id);
		coordinator.resolveCloseGuard(true);
		await vi.waitFor(() => expect(coordinator.closeGuardRequest?.surfaceId).toBe(drafts[2].id));
		expect(disposeSurface).not.toHaveBeenCalled();
		expect(layout.revision).toBe(revision);
		coordinator.resolveCloseGuard(accepted);
		expect(await closing).toBe(accepted);
		if (!accepted) {
			expect(layout.snapshot).toBe(snapshot);
			expect(layout.revision).toBe(revision);
			expect(disposeSurface).not.toHaveBeenCalled();
			return;
		}
		expect(layout.revision).toBe(revision + 1);
		expect(disposeSurface).toHaveBeenCalledTimes(drafts.length);
		for (const draft of drafts) {
			expect(disposeSurface).toHaveBeenCalledWith(draft);
			expect(layout.surface(draft.id)).toBeNull();
		}
	});
});

describe('closing all other tabs', () => {
	const chat = CANONICAL_CHAT_SURFACE_ID;

	it('keeps an inactive tab and closes only its siblings in one publication', async () => {
		const { coordinator, layout, files, terminals, singletons } = createHarness();
		await coordinator.placeFileSession('kept', { type: 'window', windowId: 'window-files' });
		const otherTabs = windowTabs(layout.snapshot, 'window-files');
		await coordinator.placeFileSession('closed', { type: 'window', windowId: 'window-main' });
		const terminalId = await coordinator.createTerminal('window-main');
		const revision = layout.revision;
		expect(coordinator.isOtherTabsCloseBlocked('window-main', chat)).toBe(false);
		expect(await coordinator.closeOtherTabs('window-main', chat)).toBe(true);
		expect(layout.revision).toBe(revision + 1);
		expect(windowTabs(layout.snapshot, 'window-main')).toEqual({
			order: [chat],
			activeId: chat,
			mru: [chat],
		});
		expect(windowTabs(layout.snapshot, 'window-files')).toEqual(otherTabs);
		expect(coordinator.currentWindowId).toBe('window-main');
		expect(files.destroy).toHaveBeenCalledExactlyOnceWith('closed');
		expect(singletons.disposeSurface).toHaveBeenCalledWith('git');
		expect(layout.snapshot.unplacedTerminalIds).toContain(terminalId);
		expect(terminals.requestTermination).not.toHaveBeenCalled();
		expect(coordinator.isOtherTabsCloseBlocked('window-main', chat)).toBe(true);
	});

	it('protects missing, misplaced and sole tabs and the last Chat view', async () => {
		const { coordinator, layout } = createHarness();
		const before = layout.snapshot;
		for (const [windowId, kept] of [
			['window-main', 'missing'],
			['window-main', CANONICAL_FILES_SURFACE_ID],
			['window-files', CANONICAL_FILES_SURFACE_ID],
			['window-main', 'singleton:git'],
		] as const) {
			expect(coordinator.isOtherTabsCloseBlocked(windowId, kept)).toBe(true);
			expect(await coordinator.closeOtherTabs(windowId, kept)).toBe(false);
		}
		expect(layout.snapshot).toBe(before);
		await coordinator.showChatInWindow('another', 'window-files');
		expect(await coordinator.closeOtherTabs('window-main', 'singleton:git')).toBe(true);
		expect(windowTabs(layout.snapshot, 'window-main').order).toEqual(['singleton:git']);
	});

	it('prevents concurrent closes and honors a later file cancellation', async () => {
		const confirmDestructive = vi.fn().mockResolvedValueOnce(true).mockResolvedValueOnce(false);
		const { coordinator, layout, files, singletons } = createHarness({ confirmDestructive });
		await coordinator.placeFileSession('first', { type: 'window', windowId: 'window-main' });
		await coordinator.placeFileSession('second', { type: 'window', windowId: 'window-main' });
		const before = layout.snapshot;
		const closing = coordinator.closeOtherTabs('window-main', chat);
		expect(await coordinator.closeOtherTabs('window-main', chat)).toBe(false);
		expect(await closing).toBe(false);
		expect(confirmDestructive).toHaveBeenCalledTimes(2);
		expect(layout.snapshot).toBe(before);
		expect(files.destroy).not.toHaveBeenCalled();
		expect(singletons.disposeSurface).not.toHaveBeenCalled();
		expect(coordinator.isOtherTabsCloseBlocked('window-main', chat)).toBe(false);
	});

	it('does not start when the tab to keep is already closing', async () => {
		const guard = Promise.withResolvers<boolean>();
		const { coordinator, layout } = createHarness({ confirmDestructive: () => guard.promise });
		await coordinator.placeFileSession('kept', { type: 'window', windowId: 'window-files' });
		const before = layout.snapshot;
		const kept = fileSurfaceId('kept');
		const closing = coordinator.closeSurface(kept);
		expect(await coordinator.closeOtherTabs('window-files', kept)).toBe(false);
		guard.resolve(false);
		expect(await closing).toBe(false);
		expect(layout.snapshot).toBe(before);
	});

	it('blocks the entire close when a sibling is busy', async () => {
		const { coordinator, layout } = createHarness({ pendingGitSurfaceIds: ['singleton:git'] });
		const before = layout.snapshot;
		expect(coordinator.isOtherTabsCloseBlocked('window-main', chat)).toBe(true);
		expect(await coordinator.closeOtherTabs('window-main', chat)).toBe(false);
		expect(layout.snapshot).toBe(before);
	});
});

describe('closing all other windows', () => {
	it('keeps the requested window and active tab while releasing other windows together', async () => {
		const { coordinator, layout, files, terminals } = createHarness({ includePortableTabs: false });
		await coordinator.placeFileSession('other-file', { type: 'window', windowId: 'window-main' });
		const terminalId = 'close-others-running';
		terminals.sessions[terminalId] = {
			metadata: terminalMetadata(terminalId),
			attachmentState: 'attached',
		};
		await coordinator.openTerminalSession(terminalId, 'window-files');
		await coordinator.openChatInNewWindow('kept-chat', 'window-main', 'bottom');
		const keptWindowId = coordinator.currentWindowId;
		const activeId = windowTabs(layout.snapshot, keptWindowId).activeId;
		expect(coordinator.isOtherWindowsCloseBlocked(keptWindowId)).toBe(false);
		await expect(coordinator.closeOtherWindows(keptWindowId)).resolves.toBe(true);
		expect(collectWindowNodes(layout.snapshot.desktopRoot).map((window) => window.id)).toEqual([
			keptWindowId,
		]);
		expect(windowTabs(layout.snapshot, keptWindowId).activeId).toBe(activeId);
		expect(coordinator.currentWindowId).toBe(keptWindowId);
		expect(files.destroy).toHaveBeenCalledWith('other-file');
		expect(layout.snapshot.unplacedTerminalIds).toContain(terminalId);
		expect(terminals.requestTermination).not.toHaveBeenCalled();
		expect(coordinator.isOtherWindowsCloseBlocked(keptWindowId)).toBe(true);
	});

	it('does not close any windows when a later file confirmation is canceled', async () => {
		const confirmDestructive = vi.fn().mockResolvedValueOnce(true).mockResolvedValueOnce(false);
		const { coordinator, layout, files } = createHarness({ confirmDestructive });
		await coordinator.placeFileSession('first', { type: 'window', windowId: 'window-main' });
		await coordinator.placeFileSession('second', { type: 'window', windowId: 'window-files' });
		await coordinator.openChatInNewWindow('kept-chat', 'window-main', 'bottom');
		const before = layout.snapshot;
		await expect(coordinator.closeOtherWindows(coordinator.currentWindowId)).resolves.toBe(false);
		expect(confirmDestructive).toHaveBeenCalledTimes(2);
		expect(layout.snapshot).toBe(before);
		expect(files.destroy).not.toHaveBeenCalled();
	});

	it('protects the last Chat view, missing windows, and the only window', async () => {
		const { coordinator, layout } = createHarness({ includePortableTabs: false });
		const before = layout.snapshot;
		expect(coordinator.isOtherWindowsCloseBlocked('window-files')).toBe(true);
		await expect(coordinator.closeOtherWindows('window-files')).resolves.toBe(false);
		await expect(coordinator.closeOtherWindows('window-missing')).resolves.toBe(false);
		expect(layout.snapshot).toBe(before);
		await coordinator.closeOtherWindows('window-main');
		await expect(coordinator.closeOtherWindows('window-main')).resolves.toBe(false);
	});

	it('reserves every window while confirming and honors Commit draft cancellation', async () => {
		const { coordinator, layout, singletons } = createHarness();
		await coordinator.openSingleton('commit');
		singletons.commit.retainedDraftCount = 1;
		const before = layout.snapshot;
		const closing = coordinator.closeOtherWindows('window-main');
		await vi.waitFor(() => expect(coordinator.closeGuardRequest).not.toBeNull());
		expect(coordinator.isOtherWindowsCloseBlocked('window-main')).toBe(true);
		await expect(coordinator.closeOtherWindows('window-main')).resolves.toBe(false);
		coordinator.resolveCloseGuard(false);
		await expect(closing).resolves.toBe(false);
		expect(layout.snapshot).toBe(before);
		expect(singletons.commit.discardDrafts).not.toHaveBeenCalled();
		expect(coordinator.isOtherWindowsCloseBlocked('window-main')).toBe(false);
	});

	it('blocks the whole operation while a file mutation is pending', async () => {
		const { coordinator, layout, files } = createHarness({ filePendingMutationCount: 1 });
		await coordinator.placeFileSession('pending', { type: 'window', windowId: 'window-files' });
		const before = layout.snapshot;
		expect(coordinator.isOtherWindowsCloseBlocked('window-main')).toBe(true);
		await expect(coordinator.closeOtherWindows('window-main')).resolves.toBe(false);
		expect(layout.snapshot).toBe(before);
		expect(files.confirmDestructive).not.toHaveBeenCalled();
	});
});

describe('responsive window merging', () => {
	it('keeps the current tab, transfers files and terminals, and never invokes close guards', async () => {
		const { coordinator, layout, files, terminals } = createHarness({ includePortableTabs: false });
		await coordinator.openChatInNewWindow('other-chat', 'window-main', 'bottom');
		const chatWindowId = coordinator.currentWindowId;
		await coordinator.placeFileSession('dirty', { type: 'window', windowId: chatWindowId });
		const terminalId = await coordinator.createTerminal(chatWindowId);
		await coordinator.focusSurface(CANONICAL_CHAT_SURFACE_ID);
		const selected = windowTabs(layout.snapshot, 'window-main').activeId;
		await expect(coordinator.fitWindowsToHost(() => ({ width: 300, height: 200 }))).resolves.toBe(
			true,
		);
		expect(windowCountOf(layout.snapshot)).toBe(1);
		expect(coordinator.currentWindowId).toBe('window-main');
		expect(windowTabs(layout.snapshot, 'window-main').activeId).toBe(selected);
		expect(windowTabs(layout.snapshot, 'window-main').order).toEqual(
			expect.arrayContaining([
				'singleton:files',
				fileSurfaceId('dirty'),
				terminalSurfaceId(terminalId),
			]),
		);
		expect(coordinator.closeGuardRequest).toBeNull();
		expect(files.confirmDestructive).not.toHaveBeenCalled();
		expect(terminals.requestTermination).not.toHaveBeenCalled();
		const revision = layout.revision;
		await coordinator.fitWindowsToHost(() => ({ width: 2400, height: 1200 }));
		expect(layout.revision).toBe(revision);
		expect(windowCountOf(layout.snapshot)).toBe(1);
	});
	it('transfers the last Chat view into a non-Chat current window without selecting it', async () => {
		const { coordinator, layout } = createHarness({ includePortableTabs: false });
		await coordinator.showChatInCurrentWindow('retained-chat');
		await coordinator.focusSurface('singleton:files');
		const publication = { publish: vi.fn(), rollback: vi.fn() };
		const transfer = vi.fn(() => publication);
		coordinator.registerChatSurfaceTransferPort({ prepareChatSurfaceTransfer: transfer });
		await coordinator.fitWindowsToHost(() => ({ width: 300, height: 200 }));
		expect(coordinator.currentWindowId).toBe('window-files');
		expect(windowTabs(layout.snapshot, 'window-files').activeId).toBe('singleton:files');
		expect(layout.surface(chatViewSurfaceId('window-files'))).toMatchObject({
			chatId: 'retained-chat',
		});
		expect(transfer).toHaveBeenCalledOnce();
		expect(publication.publish).toHaveBeenCalledOnce();
	});
	it.each(['chat-b', null])(
		'keeps the focused run when an unfocused Chat window merges on shrink (%s)',
		async (sourceChatId) => {
			const { coordinator, layout } = createHarness({ includePortableTabs: false });
			const run = workflowRunSurface('run-a');
			await coordinator.openWorkflowSurface(run, 'window-main');
			layout.publish(
				layout.revision,
				reduceWorkspaceLayout(layout.snapshot, [
					{ type: 'set-window-chat', windowId: 'window-files', chatId: sourceChatId },
				]),
			);
			await coordinator.focusSurface(run.id);
			expect(coordinator.currentWindowId).toBe('window-main');
			const publication = { publish: vi.fn(), rollback: vi.fn() };
			const transfer = vi.fn(() => publication);
			coordinator.registerChatSurfaceTransferPort({ prepareChatSurfaceTransfer: transfer });

			await expect(coordinator.fitWindowsToHost(() => ({ width: 300, height: 200 }))).resolves.toBe(
				true,
			);

			expect(windowCountOf(layout.snapshot)).toBe(1);
			expect(coordinator.currentWindowId).toBe('window-main');
			expect(windowTabs(layout.snapshot, 'window-main')).toEqual({
				order: [run.id, CANONICAL_FILES_SURFACE_ID],
				activeId: run.id,
				mru: [run.id, CANONICAL_FILES_SURFACE_ID],
			});
			expect(layout.surface(run.id)).toEqual(run);
			expect(layout.surface(CANONICAL_CHAT_SURFACE_ID)).toBeNull();
			expect(layout.surface(chatViewSurfaceId('window-files'))).toBeNull();
			expect(transfer).not.toHaveBeenCalled();
			expect(publication.publish).not.toHaveBeenCalled();
		},
	);
	it('does not prune fullscreen, mobile, or an unmeasured host', async () => {
		const { coordinator, layout } = createHarness();
		await coordinator.fitWindowsToHost(() => null);
		expect(windowCountOf(layout.snapshot)).toBe(2);
		await coordinator.enterWindowFullscreen('window-main');
		await coordinator.fitWindowsToHost(() => ({ width: 1, height: 1 }));
		expect(windowCountOf(layout.snapshot)).toBe(2);
		await coordinator.enterMobilePresentation();
		await coordinator.fitWindowsToHost(() => ({ width: 1, height: 1 }));
		expect(windowCountOf(layout.snapshot)).toBe(2);
	});
	it('defers a merge while a close guard owns a source and succeeds after cancellation', async () => {
		const guard = Promise.withResolvers<boolean>();
		const { coordinator, layout } = createHarness({ confirmDestructive: () => guard.promise });
		await coordinator.placeFileSession('guarded', { type: 'window', windowId: 'window-files' });
		const closing = coordinator.closeSurface(fileSurfaceId('guarded'));
		await Promise.resolve();
		await expect(coordinator.fitWindowsToHost(() => ({ width: 300, height: 200 }))).resolves.toBe(
			false,
		);
		expect(windowCountOf(layout.snapshot)).toBe(2);
		guard.resolve(false);
		await closing;
		await coordinator.fitWindowsToHost(() => ({ width: 300, height: 200 }));
		expect(windowCountOf(layout.snapshot)).toBe(1);
		expect(layout.surface(fileSurfaceId('guarded'))).not.toBeNull();
	});
});

describe('forked chat placement', () => {
	function forkWindowId(snapshot: WorkspaceLayoutSnapshot, chatId: string): WorkspaceWindowId {
		const windowId = findWorkspaceChatPlacement(snapshot, chatId)?.windowId;
		if (!windowId) throw new Error(`Chat ${chatId} is not placed`);
		return windowId;
	}

	function splitOf(snapshot: WorkspaceLayoutSnapshot, windowId: WorkspaceWindowId) {
		const entry = computeWindowRects(snapshot.desktopRoot).partitions.find(({ partition }) =>
			partition.children.some((child) => child.type === 'window' && child.id === windowId),
		);
		if (!entry) return null;
		return {
			direction: entry.partition.direction,
			windowIds: entry.partition.children.map((child) =>
				child.type === 'window' ? child.id : null,
			),
		};
	}

	it('splits beside the source window and keeps the source chat in place', async () => {
		const { coordinator, layout } = createHarness();
		await coordinator.showChatInCurrentWindow('chat-a');
		const windowCount = windowCountOf(layout.snapshot);

		await coordinator.openForkedChat('fork-a', 'chat-a', 'split-auto');

		const destinationWindowId = forkWindowId(layout.snapshot, 'fork-a');
		expect(windowCountOf(layout.snapshot)).toBe(windowCount + 1);
		expect(layout.surface(chatViewSurfaceId('window-main'))).toMatchObject({ chatId: 'chat-a' });
		expect(splitOf(layout.snapshot, destinationWindowId)).toEqual({
			direction: 'horizontal',
			windowIds: ['window-main', destinationWindowId],
		});
		expect(coordinator.currentWindowId).toBe(destinationWindowId);
		expect(coordinator.focusedChatId).toBe('fork-a');
	});

	it('splits only below the source when the preference is below', async () => {
		const { coordinator, layout } = createHarness();
		await coordinator.showChatInCurrentWindow('chat-a');

		await coordinator.openForkedChat('fork-a', 'chat-a', 'split-below');

		const destinationWindowId = forkWindowId(layout.snapshot, 'fork-a');
		expect(splitOf(layout.snapshot, destinationWindowId)).toEqual({
			direction: 'vertical',
			windowIds: ['window-main', destinationWindowId],
		});
	});

	it('replaces the source instead of splitting below when the preference is right', async () => {
		const { coordinator, layout } = createHarness({
			resolveSplitAdmission: (_snapshot, { edge }) =>
				edge === 'bottom' ? { allowed: true } : { allowed: false, reason: 'too-small' },
			windowsFitHost: () => false,
		});
		await coordinator.showChatInCurrentWindow('chat-a');
		const windowCount = windowCountOf(layout.snapshot);

		await coordinator.openForkedChat('fork-a', 'chat-a', 'split-right');

		expect(windowCountOf(layout.snapshot)).toBe(windowCount);
		expect(layout.surface(chatViewSurfaceId('window-main'))).toMatchObject({ chatId: 'fork-a' });
	});

	it('replaces the source without splitting when the preference is replace', async () => {
		const { coordinator, layout } = createHarness();
		await coordinator.showChatInCurrentWindow('chat-a');
		const windowCount = windowCountOf(layout.snapshot);

		await coordinator.openForkedChat('fork-a', 'chat-a', 'replace');

		expect(windowCountOf(layout.snapshot)).toBe(windowCount);
		expect(layout.surface(chatViewSurfaceId('window-main'))).toMatchObject({ chatId: 'fork-a' });
		expect(coordinator.focusedChatId).toBe('fork-a');
	});

	it('anchors on the source window rather than the focused window', async () => {
		const { coordinator, layout } = createHarness();
		await coordinator.showChatInCurrentWindow('chat-a');
		const otherWindowId = await coordinator.openChatInNewWindow('chat-b', 'window-main', 'right');
		expect(coordinator.currentWindowId).toBe(otherWindowId);

		await coordinator.openForkedChat('fork-a', 'chat-a', 'split-auto');

		const destinationWindowId = forkWindowId(layout.snapshot, 'fork-a');
		expect(splitOf(layout.snapshot, destinationWindowId)?.windowIds).toEqual([
			'window-main',
			destinationWindowId,
		]);
		expect(layout.surface(chatViewSurfaceId(otherWindowId))).toMatchObject({ chatId: 'chat-b' });
	});

	it('splits below the source when neither a split nor a balanced column fits beside it', async () => {
		const { coordinator, layout } = createHarness({
			resolveSplitAdmission: (_snapshot, { edge }) =>
				edge === 'bottom' ? { allowed: true } : { allowed: false, reason: 'too-small' },
			windowsFitHost: () => false,
		});
		await coordinator.showChatInCurrentWindow('chat-a');

		await coordinator.openForkedChat('fork-a', 'chat-a', 'split-auto');

		const destinationWindowId = forkWindowId(layout.snapshot, 'fork-a');
		expect(splitOf(layout.snapshot, destinationWindowId)).toEqual({
			direction: 'vertical',
			windowIds: ['window-main', destinationWindowId],
		});
		expect(layout.surface(chatViewSurfaceId('window-main'))).toMatchObject({ chatId: 'chat-a' });
	});

	describe('in a measured workspace', () => {
		async function threeColumns(width: number) {
			let hostSize: WorkspaceHostSize = { width: 4000, height: 800 };
			const harness = createHarness({
				includePortableTabs: false,
				resolveSplitAdmission: (snapshot, request) =>
					resolveWorkspaceSplitAdmission({ snapshot, hostSize, ...request }),
				windowsFitHost: (root, windowIds) => workspaceWindowsFitHost(root, windowIds, hostSize),
			});
			const { coordinator } = harness;
			await coordinator.closeWindow('window-files');
			await coordinator.showChatInCurrentWindow('chat-a');
			const middle = await coordinator.openChatInNewWindow('chat-b', 'window-main', 'right');
			const last = await coordinator.openChatInNewWindow('chat-c', middle, 'right');
			hostSize = { width, height: 800 };
			return { ...harness, middle, last };
		}

		function columnWidths(snapshot: WorkspaceLayoutSnapshot): Record<string, number> {
			return Object.fromEntries(
				computeWindowRects(snapshot.desktopRoot).windows.map(({ workspaceWindow, rect }) => [
					workspaceWindow.id,
					Math.round(rect.width * 1000) / 1000,
				]),
			);
		}

		it('adds an equal column for a right preference but never one for below', async () => {
			const right = await threeColumns(1280);
			await right.coordinator.openForkedChat('fork-b', 'chat-b', 'split-right');
			expect(windowCountOf(right.layout.snapshot)).toBe(4);
			expect(Object.values(columnWidths(right.layout.snapshot))).toEqual([0.25, 0.25, 0.25, 0.25]);

			const below = await threeColumns(1280);
			await below.coordinator.openForkedChat('fork-a', 'chat-a', 'split-below');
			const destinationWindowId = forkWindowId(below.layout.snapshot, 'fork-a');
			expect(splitOf(below.layout.snapshot, destinationWindowId)).toEqual({
				direction: 'vertical',
				windowIds: ['window-main', destinationWindowId],
			});
		});

		it('splits a lone window too narrow to halve below rather than into narrow columns', async () => {
			const hostSize: WorkspaceHostSize = { width: 600, height: 1000 };
			const { coordinator, layout } = createHarness({
				includePortableTabs: false,
				resolveSplitAdmission: (snapshot, request) =>
					resolveWorkspaceSplitAdmission({ snapshot, hostSize, ...request }),
				windowsFitHost: (root, windowIds) => workspaceWindowsFitHost(root, windowIds, hostSize),
			});
			await coordinator.closeWindow('window-files');
			await coordinator.showChatInCurrentWindow('chat-a');

			await coordinator.openForkedChat('fork-a', 'chat-a', 'split-auto');

			const destinationWindowId = forkWindowId(layout.snapshot, 'fork-a');
			expect(splitOf(layout.snapshot, destinationWindowId)).toEqual({
				direction: 'vertical',
				windowIds: ['window-main', destinationWindowId],
			});
		});

		it('adds an equal column beside a source too narrow to halve', async () => {
			const { coordinator, layout, middle, last } = await threeColumns(1280);

			await coordinator.openForkedChat('fork-b', 'chat-b', 'split-auto');

			const destinationWindowId = forkWindowId(layout.snapshot, 'fork-b');
			const order = computeWindowRects(layout.snapshot.desktopRoot).windows.map(
				({ workspaceWindow }) => workspaceWindow.id,
			);
			expect(order).toEqual(['window-main', middle, destinationWindowId, last]);
			expect(Object.values(columnWidths(layout.snapshot))).toEqual([0.25, 0.25, 0.25, 0.25]);
			expect(layout.surface(chatViewSurfaceId(middle))).toMatchObject({ chatId: 'chat-b' });
			expect(coordinator.focusedChatId).toBe('fork-b');
		});
	});

	it.each(['too-small', 'resource-ceiling', 'fullscreen'] as const)(
		'replaces the source chat when %s blocks every split',
		async (reason) => {
			let blocked = false;
			const { coordinator, layout } = createHarness({
				resolveSplitAdmission: (snapshot, request) =>
					blocked ? { allowed: false, reason } : resolveUnmeasuredWorkspaceSplit(snapshot, request),
				windowsFitHost: () => !blocked,
			});
			await coordinator.showChatInCurrentWindow('chat-a');
			const otherWindowId = await coordinator.openChatInNewWindow('chat-b', 'window-main', 'right');
			const windowCount = windowCountOf(layout.snapshot);
			blocked = true;

			await coordinator.openForkedChat('fork-a', 'chat-a', 'split-auto');

			expect(windowCountOf(layout.snapshot)).toBe(windowCount);
			expect(layout.surface(chatViewSurfaceId('window-main'))).toMatchObject({ chatId: 'fork-a' });
			expect(layout.surface(chatViewSurfaceId(otherWindowId))).toMatchObject({ chatId: 'chat-b' });
			expect(coordinator.focusedChatId).toBe('fork-a');
		},
	);

	it('leaves another window fullscreen to show the fork in place of its source', async () => {
		const { coordinator, layout } = createHarness();
		await coordinator.showChatInCurrentWindow('chat-a');
		const otherWindowId = await coordinator.openChatInNewWindow('chat-b', 'window-main', 'right');
		await coordinator.enterWindowFullscreen(otherWindowId);

		await coordinator.openForkedChat('fork-a', 'chat-a', 'split-auto');

		expect(layout.snapshot.fullscreenWindowId).toBeNull();
		expect(layout.surface(chatViewSurfaceId('window-main'))).toMatchObject({ chatId: 'fork-a' });
		expect(layout.surface(chatViewSurfaceId(otherWindowId))).toMatchObject({ chatId: 'chat-b' });
		expect(coordinator.focusedChatId).toBe('fork-a');
	});

	it('keeps a fullscreen source window fullscreen while the fork replaces it', async () => {
		const { coordinator, layout } = createHarness();
		await coordinator.showChatInCurrentWindow('chat-a');
		await coordinator.enterWindowFullscreen('window-main');
		const windowCount = windowCountOf(layout.snapshot);

		await coordinator.openForkedChat('fork-a', 'chat-a', 'split-auto');

		expect(windowCountOf(layout.snapshot)).toBe(windowCount);
		expect(layout.snapshot.fullscreenWindowId).toBe('window-main');
		expect(layout.surface(chatViewSurfaceId('window-main'))).toMatchObject({ chatId: 'fork-a' });
	});

	it('falls back to the focused window when the source chat is not placed', async () => {
		const { coordinator, layout } = createHarness();
		await coordinator.showChatInCurrentWindow('chat-a');

		await coordinator.openForkedChat('fork-a', 'chat-unplaced', 'split-auto');

		const destinationWindowId = forkWindowId(layout.snapshot, 'fork-a');
		expect(splitOf(layout.snapshot, destinationWindowId)?.windowIds).toEqual([
			'window-main',
			destinationWindowId,
		]);
	});

	it('replaces the single mobile presentation', async () => {
		const { coordinator, layout, appShell } = createHarness();
		await coordinator.showChatInCurrentWindow('chat-a');
		appShell.isMobile = true;
		await coordinator.enterMobilePresentation();
		const windowCount = windowCountOf(layout.snapshot);

		await coordinator.openForkedChat('fork-a', 'chat-a', 'split-auto');

		expect(windowCountOf(layout.snapshot)).toBe(windowCount);
		expect(layout.surface(chatViewSurfaceId('window-main'))).toMatchObject({ chatId: 'fork-a' });
		expect(layout.snapshot.mobileActiveSurfaceId).toBe(chatViewSurfaceId('window-main'));
	});

	it('activates an already placed fork instead of opening another window', async () => {
		const { coordinator, layout } = createHarness();
		await coordinator.showChatInCurrentWindow('chat-a');
		await coordinator.openForkedChat('fork-a', 'chat-a', 'split-auto');
		const destinationWindowId = forkWindowId(layout.snapshot, 'fork-a');
		await coordinator.focusSurface(chatViewSurfaceId('window-main'));
		const windowCount = windowCountOf(layout.snapshot);

		await coordinator.openForkedChat('fork-a', 'chat-a', 'split-auto');

		expect(windowCountOf(layout.snapshot)).toBe(windowCount);
		expect(coordinator.currentWindowId).toBe(destinationWindowId);
	});
});

describe('delegated chat placement', () => {
	const request = {
		target: { kind: 'chat', chatId: 'child' },
		windowId: 'window-files',
		sourceChatId: 'parent',
		sourceSurfaceId: chatViewSurfaceId('window-files'),
		mobile: false,
		swap: false,
		isCurrent: () => true,
	} as const;

	it.each([false, true])('respects the swap preference (%s) in fullscreen', async (swap) => {
		const { coordinator, layout } = createHarness();
		await coordinator.showChatInCurrentWindow('child');
		await coordinator.showChatInWindow('parent', 'window-files');
		await coordinator.enterWindowFullscreen('window-files');
		await coordinator.openRelated({ ...request, swap });
		expect(coordinator.focusedChatId).toBe('child');
		expect(coordinator.currentWindowId).toBe(swap ? 'window-files' : 'window-main');
		expect(layout.surface(chatViewSurfaceId('window-files'))).toMatchObject({
			chatId: swap ? 'child' : 'parent',
		});
	});

	it('ignores stale parentage and changed sources without retargeting the focused window', async () => {
		const { coordinator } = createHarness();
		await coordinator.showChatInWindow('parent', 'window-files');
		await coordinator.showChatInWindow('other', 'window-main');
		for (const source of ['gone', 'parent']) {
			await expect(
				coordinator.openRelated({
					...request,
					sourceChatId: source,
					swap: true,
					isCurrent: () => source !== 'parent',
				}),
			).resolves.toBeNull();
			expect(coordinator.focusedChatId).toBe('other');
		}
		await coordinator.openRelated(request);
		expect(coordinator.currentWindowId).toBe('window-files');
		expect(coordinator.focusedChatId).toBe('child');
	});

	it.each([false, true])(
		'opens a mobile delegate without swapping, already open=%s',
		async (existing) => {
			const { coordinator, layout } = createHarness();
			if (existing) await coordinator.showChatInWindow('child', 'window-main');
			await coordinator.showChatInWindow('parent', 'window-files');
			await coordinator.enterMobilePresentation();
			const destination = chatViewSurfaceId(existing ? 'window-main' : 'window-files');
			await expect(
				coordinator.openRelated({ ...request, mobile: true, swap: true }),
			).resolves.toBe(destination);
			expect(layout.snapshot.mobileActiveSurfaceId).toBe(destination);
			expect(layout.snapshot.mobileReturnStack).toEqual([]);
			expect(coordinator.focusedChatId).toBe('child');
			if (existing)
				expect(layout.surface(request.sourceSurfaceId)).toMatchObject({ chatId: 'parent' });
		},
	);

	it.each([false, true])(
		'silently skips a delegate invalidated in the queue, mobile=%s',
		async (mobile) => {
			const onLayoutChanged = vi.fn();
			const { coordinator, layout, appShell } = createHarness({ onLayoutChanged });
			await coordinator.showChatInWindow('parent', 'window-files');
			if (mobile) await coordinator.enterMobilePresentation();
			const before = layout.snapshot;
			onLayoutChanged.mockClear();
			appShell.requestComposerFocus.mockClear();
			let current = true;
			const pending = coordinator.openRelated({ ...request, mobile, isCurrent: () => current });
			current = false;
			await expect(pending).resolves.toBeNull();
			expect(layout.snapshot).toBe(before);
			expect(appShell.requestComposerFocus).not.toHaveBeenCalled();
			expect(onLayoutChanged).not.toHaveBeenCalled();
		},
	);

	it.each([false, true])(
		'ignores a queued selection across a mode switch, mobile=%s',
		async (mobile) => {
			const { coordinator, layout } = createHarness();
			await coordinator.showChatInWindow('parent', 'window-files');
			if (mobile) await coordinator.enterMobilePresentation();
			const switching = mobile
				? coordinator.exitMobilePresentation()
				: coordinator.enterMobilePresentation();
			const pending = coordinator.openRelated({ ...request, mobile });
			await switching;
			await expect(pending).resolves.toBeNull();
			expect(layout.surface(request.sourceSurfaceId)).toMatchObject({ chatId: 'parent' });
		},
	);

	it.each([false, true])(
		'ignores a queued selection when the same surface changes chats, mobile=%s',
		async (mobile) => {
			const { coordinator, layout } = createHarness();
			await coordinator.showChatInWindow('parent', 'window-files');
			if (mobile) await coordinator.enterMobilePresentation();
			const switching = coordinator.showChatInWindow('other', 'window-files');
			const pending = coordinator.openRelated({ ...request, mobile });
			await switching;
			await expect(pending).resolves.toBeNull();
			expect(layout.surface(request.sourceSurfaceId)).toMatchObject({ chatId: 'other' });
		},
	);

	it('ignores a mobile selection after another surface becomes active', async () => {
		const { coordinator, layout } = createHarness();
		await coordinator.showChatInWindow('parent', 'window-files');
		await coordinator.enterMobilePresentation();
		const switching = coordinator.showChatInWindow('other', 'window-main');
		const pending = coordinator.openRelated({ ...request, mobile: true });
		await switching;
		await expect(pending).resolves.toBeNull();
		expect(layout.snapshot.mobileActiveSurfaceId).toBe(chatViewSurfaceId('window-main'));
		expect(layout.surface(request.sourceSurfaceId)).toMatchObject({ chatId: 'parent' });
	});

	it('reports a genuine publication failure', async () => {
		const { coordinator } = createHarness({ failLayoutPublishAt: 2 });
		await coordinator.showChatInWindow('parent', 'window-files');
		await expect(coordinator.openRelated(request)).rejects.toThrow('layout publication failed');
	});
});
describe('owning run placement', () => {
	const request = {
		target: { kind: 'run', runId: 'run-a' },
		windowId: 'window-files',
		sourceChatId: 'parent',
		sourceSurfaceId: chatViewSurfaceId('window-files'),
		mobile: false,
		swap: false,
		isCurrent: () => true,
	} as const;

	it('replaces the presented source Chat and reports a stale request', async () => {
		const { workspace: workflows } = workflowWorkspaceHarness();
		const { coordinator, layout } = createHarness({ workflows });
		await coordinator.showChatInWindow('parent', 'window-files');

		await expect(coordinator.openRelated(request)).resolves.toBe('workflow-run:run-a');
		expect(layout.surface(request.sourceSurfaceId)).toBeNull();
		expect(windowTabs(layout.snapshot, 'window-files').activeId).toBe('workflow-run:run-a');
		await expect(
			coordinator.openRelated({ ...request, isCurrent: () => false }),
		).resolves.toBeNull();
		workflows.destroy();
	});

	it.each([false, true])(
		'respects the swap preference (%s) for a run placed elsewhere',
		async (swap) => {
			const { workspace: workflows } = workflowWorkspaceHarness();
			const { coordinator, layout } = createHarness({ workflows });
			await coordinator.openWorkflowSurface(workflowRunSurface('run-a'), 'window-main');
			await coordinator.showChatInWindow('parent', 'window-files');

			await coordinator.openRelated({ ...request, swap });
			expect(coordinator.currentWindowId).toBe(swap ? 'window-files' : 'window-main');
			expect(layout.surface('workflow-run:run-a')?.type).toBe('workflow-run');
			expect(findWorkspaceChatPlacement(layout.snapshot, 'parent')?.windowId).toBe(
				swap ? 'window-main' : 'window-files',
			);
			workflows.destroy();
		},
	);

	it('replaces the mobile screen without a desktop swap', async () => {
		const { workspace: workflows } = workflowWorkspaceHarness();
		const { coordinator, layout } = createHarness({ workflows });
		await coordinator.showChatInWindow('parent', 'window-files');
		await coordinator.enterMobilePresentation();

		await expect(coordinator.openRelated({ ...request, mobile: true, swap: true })).resolves.toBe(
			'workflow-run:run-a',
		);
		expect(layout.snapshot.mobileActiveSurfaceId).toBe('workflow-run:run-a');
		expect(layout.snapshot.mobileOnlySurfaceIds).toEqual(['workflow-run:run-a']);
		expect(findWorkspaceChatPlacement(layout.snapshot, 'parent')?.windowId).toBe('window-files');
		workflows.destroy();
	});
});

describe('workflow run displacement', () => {
	function createRunHarness(options: Parameters<typeof createHarness>[0] = {}) {
		const { workspace: workflows, views } = workflowWorkspaceHarness();
		workflows.setOwner('owner');
		const harness = createHarness({ ...options, workflows });
		const open = (runId: string, windowId: WorkspaceWindowId = 'window-main') =>
			harness.coordinator.openWorkflowSurface(workflowRunSurface(runId), windowId);
		return { ...harness, workflows, views, open };
	}

	it('creates a run session only when its surface is published and releases it when another run takes its place', async () => {
		const { open, layout, workflows } = createRunHarness();
		const opening = open('run-a');
		expect(workflows.run('run-a')).toBeNull();
		await opening;
		const first = workflows.run('run-a')!;
		const release = vi.spyOn(first, 'dispose');

		await open('run-a');
		expect(workflows.run('run-a')).toBe(first);
		await open('run-b');
		expect(release).toHaveBeenCalledOnce();
		expect(workflows.run('run-a')).toBeNull();
		const second = workflows.run('run-b')!;
		const releaseSecond = vi.spyOn(second, 'dispose');
		await open('run-a');
		expect(workflows.run('run-a')).not.toBe(first);
		expect(releaseSecond).toHaveBeenCalledOnce();
		expect(workflows.run('run-b')).toBeNull();
		expect(layout.snapshot.surfaces['workflow-run:run-b']).toBeUndefined();
		workflows.destroy();
	});

	it('forgets an explicitly closed run exactly once', async () => {
		const { coordinator, layout, workflows, views, open } = createRunHarness();
		await open('run-a');
		workflows.run('run-a')!.setPane('source');
		const forget = vi.spyOn(workflows, 'disposeSurface');
		await coordinator.showChatInWindow('chat-b', 'window-files');

		expect(await coordinator.closeSurface('workflow-run:run-a')).toBe(true);
		expect(await coordinator.closeSurface('workflow-run:run-a')).toBe(false);
		expect(forget).toHaveBeenCalledOnce();
		expect(workflows.run('run-a')).toBeNull();
		expect(views.has('run-a')).toBe(false);
		expect(layout.snapshot.surfaces['workflow-run:run-a']).toBeUndefined();
		workflows.destroy();
	});

	it('replaces the final run with an empty Chat view in its tab slot', async () => {
		const onLayoutChanged = vi.fn();
		const { coordinator, layout, workflows, open, appShell } = createRunHarness({
			onLayoutChanged,
		});
		await coordinator.placeFileSession('notes', { type: 'window', windowId: 'window-main' });
		await open('run-a');
		const dispose = vi.spyOn(workflows, 'disposeSurface');
		const runSurfaceId = 'workflow-run:run-a';
		const filesWindow = windowTabs(layout.snapshot, 'window-files');
		const runSlot = windowTabs(layout.snapshot, 'window-main').order.indexOf(runSurfaceId);

		expect(coordinator.isSurfaceCloseBlocked(runSurfaceId)).toBe(false);
		await expect(coordinator.closeSurface(runSurfaceId)).resolves.toBe(true);
		await tick();

		expect(layout.surface(runSurfaceId)).toBeNull();
		expect(layout.surface(CANONICAL_CHAT_SURFACE_ID)).toEqual({
			id: CANONICAL_CHAT_SURFACE_ID,
			type: 'chat',
			chatId: null,
		});
		const tabs = windowTabs(layout.snapshot, 'window-main');
		expect(tabs.order[runSlot]).toBe(CANONICAL_CHAT_SURFACE_ID);
		expect(tabs.order).toHaveLength(4);
		expect(tabs.activeId).toBe(CANONICAL_CHAT_SURFACE_ID);
		expect(tabs.mru[0]).toBe(CANONICAL_CHAT_SURFACE_ID);
		expect(windowTabs(layout.snapshot, 'window-files')).toEqual(filesWindow);
		expect(coordinator.focusedChatId).toBeNull();
		expect(coordinator.lastFocusedSurfaceId).toBe(CANONICAL_CHAT_SURFACE_ID);
		expect(coordinator.composerAnchorSurfaceId).toBe(CANONICAL_CHAT_SURFACE_ID);
		expect(appShell.requestComposerFocus).toHaveBeenCalledOnce();
		expect(onLayoutChanged).toHaveBeenCalled();
		expect(dispose).toHaveBeenCalledOnce();
		expect(workflows.run('run-a')).toBeNull();
		await expect(coordinator.closeSurface(runSurfaceId)).resolves.toBe(false);
		expect(dispose).toHaveBeenCalledOnce();
		workflows.destroy();
	});

	it('keeps the active auxiliary tab when an inactive final run closes', async () => {
		const { coordinator, layout, workflows, open } = createRunHarness();
		await open('run-a');
		await coordinator.focusSurface('singleton:pull-requests');
		const revision = layout.revision;

		await expect(coordinator.closeSurface('workflow-run:run-a')).resolves.toBe(true);

		expect(layout.revision).toBe(revision + 1);
		expect(windowTabs(layout.snapshot, 'window-main').activeId).toBe('singleton:pull-requests');
		expect(windowTabs(layout.snapshot, 'window-main').order).toEqual([
			CANONICAL_CHAT_SURFACE_ID,
			'singleton:git',
			'singleton:pull-requests',
		]);
		workflows.destroy();
	});

	it('still protects the final Chat view after a run leaves its slot', async () => {
		const { coordinator, layout, workflows, open } = createRunHarness();
		await open('run-a');
		await coordinator.closeSurface('workflow-run:run-a');

		expect(coordinator.isSurfaceCloseBlocked(CANONICAL_CHAT_SURFACE_ID)).toBe(true);
		await expect(coordinator.closeSurface(CANONICAL_CHAT_SURFACE_ID)).resolves.toBe(false);
		expect(layout.surface(CANONICAL_CHAT_SURFACE_ID)).toMatchObject({ chatId: null });
		workflows.destroy();
	});

	it('replaces the final run once when its first publication fails', async () => {
		vi.spyOn(console, 'error').mockImplementation(() => undefined);
		const { coordinator, layout, workflows, open } = createRunHarness({ failLayoutPublishAt: 2 });
		await open('run-a');
		const dispose = vi.spyOn(workflows, 'disposeSurface');

		await expect(coordinator.closeSurface('workflow-run:run-a')).resolves.toBe(true);

		expect(layout.surface('workflow-run:run-a')).toBeNull();
		expect(layout.surface(CANONICAL_CHAT_SURFACE_ID)).toEqual({
			id: CANONICAL_CHAT_SURFACE_ID,
			type: 'chat',
			chatId: null,
		});
		expect(windowTabs(layout.snapshot, 'window-main').activeId).toBe(CANONICAL_CHAT_SURFACE_ID);
		expect(dispose).toHaveBeenCalledOnce();
		expect(workflows.run('run-a')).toBeNull();
		workflows.destroy();
	});

	it('leaves no session behind when the open fails to publish', async () => {
		const { open, layout, workflows } = createRunHarness({ failLayoutPublishAt: 2 });
		await open('run-a');
		const first = workflows.run('run-a');
		await expect(open('run-b')).rejects.toThrow();
		expect(layout.snapshot.surfaces['workflow-run:run-a']).toBeDefined();
		expect(workflows.run('run-a')).toBe(first);
		expect(workflows.run('run-b')).toBeNull();

		await open('run-b');
		expect(workflows.run('run-a')).toBeNull();
		expect(layout.snapshot.surfaces['workflow-run:run-a']).toBeUndefined();
		workflows.destroy();
	});
});

describe('placement destinations', () => {
	const tab = { executorId: 'local', runtimeId: 'runtime', tabId: 'tab' };

	it.each(['browser', 'editor', 'singleton'] as const)(
		'leaves placement and focus unchanged when publishing a %s fails',
		async (kind) => {
			const { coordinator, layout } = createHarness({ failLayoutPublishAt: 1 });
			const initial = layout.snapshot;
			const place = {
				browser: () => coordinator.openBrowserTab(tab, 'window-files'),
				editor: () => coordinator.openWorkflowSurface(workflowEditorSurface('draft'), 'window-files'),
				singleton: () => coordinator.openSingletonAsTab('git', 'window-files'),
			};
			await expect(place[kind]()).rejects.toThrow('layout publication failed');
			expect(layout.snapshot).toEqual(initial);
			expect(coordinator.currentWindowId).toBe('window-main');
		},
	);

	it('opens tabs in the requested window at the split ceiling', async () => {
		const { coordinator, layout } = createHarness();
		await populateWindowLimitFixture(coordinator);
		await coordinator.openBrowserTab(tab, 'window-main');
		expect(coordinator.windowOf(browserSurfaceId(tab))).toBe('window-main');
		for (const surface of [workflowEditorSurface('draft'), workflowRunSurface('run')]) {
			await coordinator.openWorkflowSurface(surface, 'window-main');
			expect(coordinator.windowOf(surface.id)).toBe('window-main');
		}
		expect(windowCountOf(layout.snapshot)).toBe(WORKSPACE_WINDOW_RESOURCE_CEILING);
	});

	it('returns to an inactive editor in Files when reopened from Main', async () => {
		const { coordinator, layout } = createHarness();
		const editor = workflowEditorSurface('draft');
		await coordinator.openWorkflowSurface(editor, 'window-files');
		await coordinator.focusSurface(CANONICAL_FILES_SURFACE_ID);
		coordinator.activateWindow('window-main');
		await coordinator.openWorkflowSurface(editor);
		expect(coordinator.currentWindowId).toBe('window-files');
		expect(windowTabs(layout.snapshot, 'window-files').activeId).toBe(editor.id);
		expect(windowTabs(layout.snapshot, 'window-main').order).not.toContain(editor.id);
	});

	it('places a phone-only editor exactly once on desktop', async () => {
		const { coordinator, layout } = createHarness();
		const editor = workflowEditorSurface('draft');
		await coordinator.enterMobilePresentation();
		await coordinator.openWorkflowSurface(editor);
		expect(layout.snapshot.mobileOnlySurfaceIds).toContain(editor.id);
		await coordinator.exitMobilePresentation();
		expect(coordinator.windowOf(editor.id)).toBe('window-main');
		expect(layout.snapshot.mobileOnlySurfaceIds).not.toContain(editor.id);
		await coordinator.openWorkflowSurface(editor, 'window-files');
		expect(coordinator.currentWindowId).toBe('window-main');
		expect(windowTabs(layout.snapshot, 'window-main').activeId).toBe(editor.id);
		expect(windowTabs(layout.snapshot, 'window-files').order).not.toContain(editor.id);
		expect(layout.snapshot.mobileOnlySurfaceIds).not.toContain(editor.id);
		expect(collectWindowNodes(layout.snapshot.desktopRoot)
			.flatMap((node) => node.tabs.order).filter((id) => id === editor.id)).toEqual([editor.id]);
	});

	it('refuses placement while a close reserves all windows', async () => {
		const confirmation = Promise.withResolvers<boolean>();
		const { coordinator, terminals } = createHarness({ confirmDestructive: () => confirmation.promise });
		await coordinator.placeFileSession('dirty', { type: 'window', windowId: 'window-files' });
		const closing = coordinator.closeWindow('window-files');
		const unavailable = 'Workspace has no destination window';
		terminals.sessions.hidden = { metadata: terminalMetadata('hidden'), attachmentState: 'detached' };
		await expect(coordinator.openTerminalSession('hidden', 'window-files')).rejects.toThrow(unavailable);
		expect(coordinator.windowOf(terminalSurfaceId('hidden'))).toBeNull();
		await expect(coordinator.openBrowserTab(tab, 'window-files')).rejects.toThrow(unavailable);
		await expect(coordinator.placeFileSession('other', {
			type: 'window', windowId: 'window-files',
		})).rejects.toThrow(unavailable);
		await coordinator.moveTabToWindow(portableSingletonDescriptor('git').id, 'window-files');
		await coordinator.openSingletonAsTab('git', 'window-files');
		expect(coordinator.windowOf(portableSingletonDescriptor('git').id)).toBe('window-main');
		for (const surface of [workflowEditorSurface('draft'), workflowRunSurface('run')]) {
			await expect(coordinator.openWorkflowSurface(surface, 'window-files')).rejects.toThrow(unavailable);
			expect(coordinator.windowOf(surface.id)).toBeNull();
		}
		confirmation.resolve(false);
		await expect(closing).resolves.toBe(false);
	});

	it('uses last focus for missing destinations except terminals and exact moves', async () => {
		const { coordinator } = createHarness();
		coordinator.activateWindow('window-files');
		await coordinator.openBrowserTab(tab, 'window-gone');
		expect(coordinator.windowOf(browserSurfaceId(tab))).toBe('window-files');
		await coordinator.placeFileSession('lost', { type: 'window', windowId: 'window-gone' });
		expect(coordinator.windowOf(fileSurfaceId('lost'))).toBe('window-files');
		for (const surface of [workflowEditorSurface('draft'), workflowRunSurface('run')]) {
			await coordinator.openWorkflowSurface(surface, 'window-gone');
			expect(coordinator.windowOf(surface.id)).toBe('window-files');
		}
		const initial = coordinator.layout.snapshot;
		await coordinator.moveTabToWindow(portableSingletonDescriptor('git').id, 'window-gone');
		expect(coordinator.layout.snapshot).toBe(initial);
		await coordinator.openSingletonAsTab('git', 'window-gone');
		expect(coordinator.windowOf(portableSingletonDescriptor('git').id)).toBe('window-main');
	});

	it('tries the default window before last focus for a terminal with a missing target', async () => {
		const { coordinator, terminals } = createHarness();
		coordinator.activateWindow('window-files');
		expect(coordinator.lastFocusedWindowId).toBe('window-files');
		expect(coordinator.defaultWindowId).toBe('window-main');
		terminals.sessions.lost = { metadata: terminalMetadata('lost'), attachmentState: 'attached' };
		await coordinator.openTerminalSession('lost', 'window-gone');
		expect(coordinator.windowOf(terminalSurfaceId('lost'))).toBe('window-main');
	});
});

describe('placement interactions', () => {
	it.each(['file', 'editor', 'browser', 'singleton', 'terminal', 'run', 'tab', 'split'] as const)(
		'cancels a drag during %s placement and clears pointer intent only for tab moves',
		async (kind) => {
			const { coordinator, workspaceInteractionGate } = createHarness();
			const pointerWindow = await coordinator.openChatInNewWindow('pointer', 'window-main');
			await coordinator.focusSurface(CANONICAL_CHAT_SURFACE_ID);
			const cancelApplicationDrag = vi.fn();
			workspaceInteractionGate.register({ cancelApplicationDrag });
			coordinator.beginWindowPointerInteraction(pointerWindow, 7);
			const git = portableSingletonDescriptor('git').id;
			const actions = {
				file: () =>
					coordinator.placeFileSession('file', { type: 'window', windowId: 'window-files' }),
				editor: () =>
					coordinator.openWorkflowSurface(workflowEditorSurface('draft'), 'window-files'),
				browser: () =>
					coordinator.openBrowserTab(
						{ executorId: 'local', runtimeId: 'runtime', tabId: 'tab' },
						'window-files',
					),
				singleton: () => coordinator.openSingletonAsTab('git', 'window-files'),
				terminal: () => coordinator.createTerminal('window-files'),
				run: () => coordinator.openWorkflowSurface(workflowRunSurface('run'), 'window-files'),
				tab: () => coordinator.moveTabToWindow(git, 'window-files'),
				split: () => coordinator.moveTabToNewWindow(git, 'window-files', 'right'),
			};
			await actions[kind]();
			expect(cancelApplicationDrag).toHaveBeenCalledOnce();
			const pointerChat = chatViewSurfaceId(pointerWindow);
			coordinator.noteSurfaceFocus(pointerChat);
			expect(coordinator.composerAnchorSurfaceId).toBe(
				kind === 'tab' || kind === 'split' ? pointerChat : CANONICAL_CHAT_SURFACE_ID,
			);
		},
	);

	it.each(['place', 'focus'] as const)(
		'records the file invoker on mobile for %s and returns to it on Back',
		async (action) => {
			const { coordinator, layout } = createHarness();
			if (action === 'focus')
				await coordinator.placeFileSession('file', { type: 'window', windowId: 'window-main' });
			await coordinator.enterMobilePresentation();
			await coordinator.openSingleton('git');
			const invoker = portableSingletonDescriptor('git').id;
			expect(layout.snapshot.mobileActiveSurfaceId).toBe(invoker);
			const stack = layout.snapshot.mobileReturnStack;
			if (action === 'place') await coordinator.placeFileSession('file');
			else await coordinator.focusFileSession('file');
			expect(layout.snapshot.mobileActiveSurfaceId).toBe(fileSurfaceId('file'));
			expect(layout.snapshot.mobileReturnStack.at(-1)?.invokerSurfaceId).toBe(invoker);
			await coordinator.mobileBack();
			expect(layout.snapshot.mobileActiveSurfaceId).toBe(invoker);
			expect(layout.snapshot.mobileReturnStack).toEqual(stack);
		},
	);
});

describe.each([
	{
		kind: 'chat',
		target: { kind: 'chat', chatId: 'child' },
		main: CANONICAL_CHAT_SURFACE_ID,
		files: chatViewSurfaceId('window-files'),
	},
	{
		kind: 'run',
		target: { kind: 'run', runId: 'child' },
		main: workflowRunSurface('child').id,
		files: workflowRunSurface('child').id,
	},
] as const)('$kind conversation placement', ({ kind, target, main, files }) => {
	function setup(options: Parameters<typeof createHarness>[0] = {}) {
		const harness = createHarness(options);
		const { coordinator, layout } = harness;
		const drop = (windowId: WorkspaceWindowId, zone: 'center' | 'right' = 'center') =>
			coordinator.dropSidebarConversation({
				snapshot: layout.snapshot,
				target,
				windowId,
				zone,
				swapEnabled: true,
			});
		const related = (isCurrent = () => true) => {
			const source = {
				windowId: 'window-main',
				sourceChatId: 'parent',
				sourceSurfaceId: CANONICAL_CHAT_SURFACE_ID,
				mobile: coordinator.isMobile,
				swap: true,
				isCurrent,
			} as const;
			return coordinator.openRelated({ ...source, target });
		};
		return { ...harness, drop, related };
	}

	it('replaces the other kind in the same slot, then moves the tab with its own identity', async () => {
		const { coordinator, layout, drop } = setup();
		if (kind === 'chat') await coordinator.openWorkflowSurface(workflowRunSurface('old'));
		else await coordinator.showChatInCurrentWindow('old');
		const order = windowTabs(layout.snapshot, 'window-main').order;
		await expect(drop('window-main')).resolves.toBe(main);
		expect(windowTabs(layout.snapshot, 'window-main').order).toEqual([main, ...order.slice(1)]);
		expect(layout.surface(order[0])).toBeNull();
		await coordinator.moveTabToWindow(main, 'window-files');
		expect(coordinator.windowOf(files)).toBe('window-files');
		expect(windowTabs(layout.snapshot, 'window-main').order).not.toContain(main);
	});

	it('opens an edge drop once and swaps an existing conversation with the active chat', async () => {
		const { coordinator, layout, drop } = setup();
		await coordinator.showChatInCurrentWindow('parent');
		const owner = await drop('window-main', 'right');
		await expect(drop('window-files', 'right')).resolves.toBe(owner);
		expect(coordinator.windowCount).toBe(3);
		await expect(drop('window-main')).resolves.toBe(main);
		expect(findWorkspaceChatPlacement(layout.snapshot, 'parent')?.windowId).toBe(owner);
		expect(coordinator.windowOf(main)).toBe('window-main');
	});

	it('preserves the different missing anchor and exact drop rules', async () => {
		const { drop, coordinator } = setup();
		await expect(drop('window-gone')).rejects.toThrow('Failed to open view');
		const split = drop('window-gone', 'right');
		if (kind === 'chat') await expect(split).resolves.toMatch(/^window-/);
		else await expect(split).rejects.toThrow('Failed to open view');
		expect(coordinator.windowCount).toBe(kind === 'chat' ? 3 : 2);
	});

	it.each(['before', 'queued'])(
		'respects a close reservation %s and releases it on refusal',
		async (timing) => {
			const confirmation = Promise.withResolvers<boolean>();
			const { coordinator, workspaceInteractionGate, layout, drop } = setup({
				confirmDestructive: () => confirmation.promise,
			});
			await coordinator.placeFileSession('dirty', { type: 'window', windowId: 'window-files' });
			await drop('window-main');
			const initial = layout.snapshot;
			const cancel = vi.spyOn(workspaceInteractionGate, 'cancelBeforeInertTransition');
			const close = () => coordinator.closeWindow('window-files');
			const closing = timing === 'before' ? close() : null;
			const before = cancel.mock.calls.length;
			const move = coordinator.moveTabToWindow(main, 'window-files');
			expect(cancel.mock.calls.length - before).toBe(timing === 'before' ? 0 : 1);
			const pending = drop('window-files');
			const result = closing ?? close();
			await expect(pending).rejects.toThrow('Failed to open view');
			await move;
			expect(layout.snapshot).toEqual(initial);
			confirmation.resolve(false);
			await expect(result).resolves.toBe(false);
			await coordinator.moveTabToWindow(main, 'window-files');
			expect(coordinator.windowOf(files)).toBe('window-files');
		},
	);

	it.each(['show', 'split', 'related', 'swap', 'tab'] as const)(
		'rolls back failed %s publication',
		async (action) => {
			const placed = action === 'swap' || action === 'tab';
			const { coordinator, layout, drop, related } = setup({ failLayoutPublishAt: placed ? 3 : 2 });
			await coordinator.showChatInCurrentWindow('parent');
			if (placed) await drop('window-files');
			const initial = layout.snapshot;
			const actions = {
				show: () => drop('window-main'),
				split: () => drop('window-main', 'right'),
				related: () => related(),
				swap: () => drop('window-main'),
				tab: () => coordinator.moveTabToWindow(files, 'window-main'),
			};
			await expect(actions[action]()).rejects.toThrow('layout publication failed');
			expect(layout.snapshot).toEqual(initial);
			await actions[action]();
			expect(layout.snapshot).not.toEqual(initial);
		},
	);

	it('drops a related request when the caller invalidates it while queued', async () => {
		const { coordinator, layout, related } = setup();
		await coordinator.showChatInCurrentWindow('parent');
		const initial = layout.snapshot;
		let live = true;
		const pending = related(() => live);
		live = false;
		await expect(pending).resolves.toBeNull();
		expect(layout.snapshot).toEqual(initial);
	});

	it('rechecks the source after a queued clearDeletedChat', async () => {
		const { coordinator, layout, related } = setup();
		await coordinator.showChatInCurrentWindow('parent');
		const clearing = coordinator.clearDeletedChat('parent');
		const pending = related();
		await clearing;
		await expect(pending).resolves.toBeNull();
		expect(layout.surface(CANONICAL_CHAT_SURFACE_ID)).toMatchObject({ chatId: null });
		expect(layout.surface(workflowRunSurface('child').id)).toBeNull();
	});

	it('focuses the existing owner if a queued run removal invalidates the swap preview', async () => {
		const { coordinator, layout, drop } = setup();
		const displaced = workflowRunSurface('displaced');
		await coordinator.openWorkflowSurface(displaced, 'window-main');
		await drop('window-files');
		const removing = coordinator.closeSurface(displaced.id);
		const pending = drop('window-main');
		await expect(removing).resolves.toBe(true);
		await expect(pending).resolves.toBe(files);
		expect(layout.surface(displaced.id)).toBeNull();
		expect(coordinator.windowOf(files)).toBe('window-files');
		expect(coordinator.lastFocusedSurfaceId).toBe(files);
	});

	it('preserves the related action result when the source is reserved before commit', async () => {
		const confirmation = Promise.withResolvers<boolean>();
		const { coordinator, layout, related } = setup({
			confirmDestructive: () => confirmation.promise,
		});
		await coordinator.placeFileSession('dirty', { type: 'window', windowId: 'window-files' });
		await coordinator.showChatInWindow('parent', 'window-main');
		const initial = layout.snapshot;
		const focused = coordinator.lastFocusedSurfaceId;
		const pending = related();
		const closing = coordinator.closeWindow('window-files');
		if (kind === 'chat') await expect(pending).rejects.toThrow('Failed to open view');
		else await expect(pending).resolves.toBe(main);
		expect(coordinator.lastFocusedSurfaceId).toBe(focused);
		expect(layout.snapshot).toEqual(initial);
		expect(layout.surface(CANONICAL_CHAT_SURFACE_ID)).toMatchObject({ chatId: 'parent' });
		confirmation.resolve(false);
		await expect(closing).resolves.toBe(false);
		await expect(related()).resolves.toBe(main);
	});

	it('keeps phone Back and desktop return semantics', async () => {
		const { coordinator, layout, related } = setup();
		await coordinator.showChatInCurrentWindow('parent');
		await coordinator.enterMobilePresentation();
		const prior = {
			invokerSurfaceId: CANONICAL_FILES_SURFACE_ID,
			invokerHost: 'mobile',
			chatId: null,
			projectPath: null,
			routeIdentity: '/',
		} as const;
		layout.publish(layout.revision, reduceWorkspaceLayout(layout.snapshot, [
			{ type: 'set-mobile-presentation', activeId: CANONICAL_CHAT_SURFACE_ID, returnStack: [prior] },
		]));
		await expect(related()).resolves.toBe(main);
		expect(layout.snapshot.mobileActiveSurfaceId).toBe(main);
		expect(layout.surface(CANONICAL_CHAT_SURFACE_ID)).toMatchObject({
			chatId: kind === 'chat' ? 'child' : 'parent',
		});
		if (kind === 'run') {
			expect(layout.snapshot.mobileReturnStack).toEqual([
				prior,
				{ ...prior, invokerSurfaceId: CANONICAL_CHAT_SURFACE_ID },
			]);
			expect(coordinator.windowOf(main)).toBeNull();
			await coordinator.mobileBack();
			expect(layout.snapshot.mobileActiveSurfaceId).toBe(CANONICAL_CHAT_SURFACE_ID);
			await related();
		} else expect(layout.snapshot.mobileReturnStack).toEqual([]);
		await coordinator.exitMobilePresentation();
		if (kind === 'run') expect(layout.surface(main)).toBeNull();
		expect(layout.surface(CANONICAL_CHAT_SURFACE_ID)).toMatchObject({
			chatId: kind === 'chat' ? 'child' : 'parent',
		});
		expect(layout.snapshot.mobileOnlySurfaceIds).not.toContain(main);
	});

	it('retains a chat slot after attempting to close the final conversation', async () => {
		const { coordinator, layout, drop } = setup();
		await drop('window-main');
		await expect(coordinator.closeSurface(main)).resolves.toBe(kind === 'run');
		expect(layout.surface(CANONICAL_CHAT_SURFACE_ID)).toMatchObject({
			chatId: kind === 'chat' ? 'child' : null,
		});
	});
});
