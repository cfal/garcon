import { describe, expect, it, vi } from 'vitest';
import { tick } from 'svelte';
import { CANONICAL_CHAT_SURFACE_ID, canonicalWorkspaceSnapshot } from '../canonical-layout.js';
import { createWorkspaceLayoutStore, reduceWorkspaceLayout } from '../workspace-layout.svelte.js';
import { MobilePresentationPlanner } from '../mobile-presentation-planner.js';
import { WorkspacePresentationController } from '../workspace-presentation-controller.svelte.js';
import { WorkspaceTransitionArbiter } from '../workspace-transition-arbiter.js';
import { WorkspaceInteractionGate } from '../workspace-interaction-gate.svelte.js';
import { TransientLayerRegistry } from '../transient-layers.svelte.js';
import { workflowRunSurface, type WorkspaceLayoutSnapshot } from '../surface-types.js';
import type { WorkspaceContext } from '../workspace-context.svelte.js';

const SOLO_RUN = workflowRunSurface('run-solo');

function soleRunSnapshot(withSelfReturnEntry = false): WorkspaceLayoutSnapshot {
	const base = reduceWorkspaceLayout(canonicalWorkspaceSnapshot(), [
		{ type: 'close-window', windowId: 'window-files' },
		{ type: 'set-window-chat', windowId: 'window-main', chatId: 'chat-a' },
	]);
	const returnStack = withSelfReturnEntry
		? [
				{
					invokerSurfaceId: CANONICAL_CHAT_SURFACE_ID,
					invokerHost: 'mobile' as const,
					chatId: 'chat-a',
					projectPath: '/project-a',
					routeIdentity: '/chat/chat-a',
				},
			]
		: [];
	const withReturnStack = reduceWorkspaceLayout(base, [
		{
			type: 'set-mobile-presentation',
			activeId: CANONICAL_CHAT_SURFACE_ID,
			returnStack,
		},
	]);
	return reduceWorkspaceLayout(withReturnStack, [
		{ type: 'register-surface', surface: SOLO_RUN, windowId: 'window-main' },
	]);
}

function currentChatContext(): WorkspaceContext {
	return {
		target: { kind: 'chat', chatId: 'chat-a', executorId: 'local', projectPath: '/project-a' },
		executorId: 'local',
		chatId: 'chat-a',
		projectPath: '/project-a',
	};
}

function presentationHarness(
	initial: WorkspaceLayoutSnapshot,
	options: {
		isMobile?: boolean;
		routeIdentity?: string;
		context?: WorkspaceContext | null;
	} = {},
) {
	const layout = createWorkspaceLayoutStore(initial);
	const appShell = { isMobile: options.isMobile ?? true, requestComposerFocus: vi.fn() };
	const workspaceInteractionGate = new WorkspaceInteractionGate();
	const reconcileRunSessions = vi.fn();
	const singletons = { disposeSurface: vi.fn(), setPresentationVisible: vi.fn() };
	const deps = {
		arbiter: new WorkspaceTransitionArbiter(layout, layout),
		terminals: { prepareRendererTransfer: vi.fn(), sessions: {} },
		workspaceContext: { current: options.context ?? null },
		appShell,
		workspaceInteractionGate,
		transientLayers: new TransientLayerRegistry(workspaceInteractionGate),
		files: { get: () => null },
		workflows: { draft: () => null, run: () => null, reconcileRunSessions },
		singletons,
		getRouteIdentity: () => options.routeIdentity ?? '/',
	} satisfies ConstructorParameters<typeof WorkspacePresentationController>[0];
	const controller = new WorkspacePresentationController(deps);
	return { controller, layout, appShell, reconcileRunSessions, singletons };
}

describe('MobilePresentationPlanner run return fallback', () => {
	it('falls back to the current mobile surface when no other return target exists', () => {
		const planner = new MobilePresentationPlanner({
			getContext: () => currentChatContext(),
			getRouteIdentity: () => '/?workflowRun=run-solo',
		});
		const snapshot = soleRunSnapshot();

		expect(Object.keys(snapshot.surfaces)).toEqual([SOLO_RUN.id]);
		expect(planner.resolveReturn(SOLO_RUN.id, snapshot)).toEqual({
			activeId: SOLO_RUN.id,
			returnStack: snapshot.mobileReturnStack,
		});
	});

	it('still prefers an available chat surface over the current run surface', () => {
		const planner = new MobilePresentationPlanner({
			getContext: () => currentChatContext(),
			getRouteIdentity: () => '/?workflowRun=run-solo',
		});
		const snapshot = reduceWorkspaceLayout(canonicalWorkspaceSnapshot(), [
			{ type: 'set-window-chat', windowId: 'window-main', chatId: 'chat-a' },
			{ type: 'register-surface', surface: SOLO_RUN },
			{
				type: 'set-mobile-presentation',
				activeId: SOLO_RUN.id,
				returnStack: [],
			},
		]);

		expect(planner.resolveReturn(SOLO_RUN.id, snapshot).activeId).toBe(CANONICAL_CHAT_SURFACE_ID);
	});
});

describe('WorkspacePresentationController mobileBack on a workflow run', () => {
	it('no-ops harmlessly when a workflow run is the sole remaining mobile surface', async () => {
		const initial = soleRunSnapshot();
		const { controller, layout, appShell, reconcileRunSessions, singletons } =
			presentationHarness(initial, {
				routeIdentity: '/?workflowRun=run-solo',
				context: currentChatContext(),
			});
		const before = layout.snapshot;
		const revisionBefore = layout.revision;
		const focusOwnerRevisionBefore = controller.focusOwnerRevision;
		const focusOwnerBefore = controller.focusOwner;
		const lastFocusedSurfaceBefore = controller.lastFocusedSurfaceId;
		const lastFocusedWindowBefore = controller.lastFocusedWindowId;
		appShell.requestComposerFocus.mockClear();

		await expect(controller.mobileBack()).resolves.toBeUndefined();
		await tick();

		expect(layout.revision).toBe(revisionBefore);
		expect(layout.snapshot).toBe(before);
		expect(layout.snapshot.desktopRoot).toEqual(before.desktopRoot);
		expect(layout.snapshot.mobileActiveSurfaceId).toBe(SOLO_RUN.id);
		expect(layout.snapshot.mobileReturnStack).toEqual(before.mobileReturnStack);
		expect(controller.isMobile).toBe(true);
		expect(controller.focusOwner).toEqual(focusOwnerBefore);
		expect(controller.focusOwnerRevision).toBe(focusOwnerRevisionBefore);
		expect(controller.lastFocusedSurfaceId).toBe(lastFocusedSurfaceBefore);
		expect(controller.lastFocusedWindowId).toBe(lastFocusedWindowBefore);
		expect(appShell.requestComposerFocus).not.toHaveBeenCalled();
		expect(reconcileRunSessions).not.toHaveBeenCalled();
		expect(singletons.disposeSurface).not.toHaveBeenCalled();
	});

	it('no-ops harmlessly when rekeyed return entries point back to the same run', async () => {
		const initial = soleRunSnapshot(true);
		expect(initial.mobileReturnStack.map((target) => target.invokerSurfaceId)).toEqual([
			SOLO_RUN.id,
		]);
		const { controller, layout, appShell } = presentationHarness(initial, {
			routeIdentity: '/chat/chat-a',
			context: currentChatContext(),
		});
		const revisionBefore = layout.revision;

		await expect(controller.mobileBack()).resolves.toBeUndefined();

		expect(layout.revision).toBe(revisionBefore);
		expect(layout.snapshot).toBe(initial);
		expect(layout.snapshot.mobileActiveSurfaceId).toBe(SOLO_RUN.id);
		expect(appShell.requestComposerFocus).not.toHaveBeenCalled();
	});

	it('returns from a mobile-only run to an available chat without changing desktop layout', async () => {
		const run = workflowRunSurface('run-mobile');
		const initial = reduceWorkspaceLayout(canonicalWorkspaceSnapshot(), [
			{ type: 'set-window-chat', windowId: 'window-main', chatId: 'chat-a' },
			{ type: 'register-surface', surface: run },
			{ type: 'set-mobile-presentation', activeId: run.id, returnStack: [] },
		]);
		const { controller, layout, appShell, reconcileRunSessions } = presentationHarness(initial, {
			routeIdentity: '/?workflowRun=run-mobile',
			context: currentChatContext(),
		});
		const desktopBefore = layout.snapshot.desktopRoot;
		appShell.requestComposerFocus.mockClear();

		await controller.mobileBack();
		await tick();

		expect(layout.snapshot.mobileActiveSurfaceId).toBe(CANONICAL_CHAT_SURFACE_ID);
		expect(layout.snapshot.desktopRoot).toEqual(desktopBefore);
		expect(layout.snapshot.mobileOnlySurfaceIds).toEqual([]);
		expect(layout.surface(run.id)).toBeNull();
		expect(controller.lastFocusedSurfaceId).toBe(CANONICAL_CHAT_SURFACE_ID);
		expect(controller.composerAnchorSurfaceId).toBe(CANONICAL_CHAT_SURFACE_ID);
		expect(appShell.requestComposerFocus).toHaveBeenCalledOnce();
		expect(reconcileRunSessions.mock.calls.map(([placed]) => [...placed])).toEqual([[]]);
	});

	it('does not change layout or focus when mobileBack is called on desktop', async () => {
		const initial = soleRunSnapshot();
		const { controller, layout, appShell } = presentationHarness(initial, {
			isMobile: false,
		});
		const before = layout.snapshot;

		await controller.mobileBack();

		expect(layout.snapshot).toBe(before);
		expect(controller.isMobile).toBe(false);
		expect(appShell.requestComposerFocus).not.toHaveBeenCalled();
	});
});
