import { tick } from 'svelte';
import { describe, expect, it, vi } from 'vitest';
import {
	CANONICAL_CHAT_SURFACE_ID,
	CANONICAL_WINDOW_ID,
	canonicalWorkspaceSnapshot,
} from '../canonical-layout.js';
import {
	createWorkspaceLayoutStore,
	reduceWorkspaceLayout,
	type WorkspaceLayoutStore,
} from '../workspace-layout.svelte.js';
import { WorkspacePresentationController } from '../workspace-presentation-controller.svelte.js';
import { WorkspaceTransitionArbiter } from '../workspace-transition-arbiter.js';
import { WorkspaceInteractionGate } from '../workspace-interaction-gate.svelte.js';
import { TransientLayerRegistry } from '../transient-layers.svelte.js';
import {
	PORTABLE_SINGLETON_KINDS,
	isMobileOnlyCapable,
	isProjectSingletonKind,
	workflowRunSurface,
	type ActiveSurfaceKind,
	type PortableSingletonKind,
	type SurfaceDescriptor,
	type WorkspaceLayoutSnapshot,
} from '../surface-types.js';
import { windowIdOfSurface } from '../window-tree.js';
import {
	SURFACE_KINDS_UNDER_TEST,
	SURFACE_KIND_BEHAVIOUR,
	snapshotWithOpenDesktopSurface,
	surfaceOfKind,
} from './surface-kind-behaviour-fixtures.js';

const opener: SurfaceDescriptor = { id: 'file:opener', type: 'file', fileSessionId: 'opener' };
const kindCases = SURFACE_KINDS_UNDER_TEST.map((kind) => ({
	kind,
	...SURFACE_KIND_BEHAVIOUR[kind],
}));
const frameHeaderCases = kindCases.filter(
	({ phoneNavigation }) => phoneNavigation === 'frame-header',
);
const leaveCases = kindCases.filter(({ kind }) => kind !== 'chat');
const singletonKindCases = PORTABLE_SINGLETON_KINDS.map((kind) => ({
	kind,
	...SURFACE_KIND_BEHAVIOUR[kind],
}));
const returnTargetCases = kindCases.filter(({ kind }) =>
	isMobileOnlyCapable(surfaceOfKind(kind)),
);

function isSingletonKind(kind: ActiveSurfaceKind): kind is PortableSingletonKind {
	return (PORTABLE_SINGLETON_KINDS as readonly string[]).includes(kind);
}

function presentationHarness(
	options: { isMobile?: boolean; initial?: WorkspaceLayoutSnapshot } = {},
) {
	const layout = createWorkspaceLayoutStore(options.initial ?? canonicalWorkspaceSnapshot());
	const appShell = { isMobile: options.isMobile ?? false, requestComposerFocus: vi.fn() };
	const workspaceInteractionGate = new WorkspaceInteractionGate();
	const singletons = { disposeSurface: vi.fn(), setPresentationVisible: vi.fn() };
	const controller = new WorkspacePresentationController({
		arbiter: new WorkspaceTransitionArbiter(layout, layout),
		terminals: { prepareRendererTransfer: vi.fn(), sessions: {} },
		workspaceContext: { current: null },
		appShell,
		workspaceInteractionGate,
		transientLayers: new TransientLayerRegistry(workspaceInteractionGate),
		files: { get: () => null },
		workflows: { draft: () => null, run: () => null, reconcileRunSessions: vi.fn() },
		singletons,
		getRouteIdentity: () => '/',
	} satisfies ConstructorParameters<typeof WorkspacePresentationController>[0]);
	return { controller, layout, singletons };
}

function snapshotWithSecondChat(): WorkspaceLayoutSnapshot {
	return reduceWorkspaceLayout(canonicalWorkspaceSnapshot(), [
		{
			type: 'open-chat-in-new-window',
			chatId: 'chat-b',
			targetWindowId: CANONICAL_WINDOW_ID,
			edge: 'right',
			newWindowId: 'window-second',
			partitionId: 'partition-second',
		},
	]);
}

async function openOnPhone(
	controller: WorkspacePresentationController,
	layout: WorkspaceLayoutStore,
	surface: SurfaceDescriptor,
): Promise<void> {
	if (surface.type === 'singleton') {
		const current = layout.snapshot;
		if (surface.kind === 'files' && windowIdOfSurface(current.desktopRoot, surface.id)) {
			layout.publish(
				layout.revision,
				reduceWorkspaceLayout(current, [{ type: 'remove-surface', surfaceId: surface.id }]),
			);
		}
		await controller.focusMobileSingleton(surface.kind);
		return;
	}
	if (surface.type === 'chat') {
		await controller.focusChat();
		return;
	}
	const current = layout.snapshot;
	const returnStack = isMobileOnlyCapable(surface)
		? controller.returnStackForTransient(surface)
		: current.mobileReturnStack;
	layout.publish(
		layout.revision,
		reduceWorkspaceLayout(current, [
			...(current.surfaces[surface.id]
				? []
				: [
						isMobileOnlyCapable(surface)
							? { type: 'register-surface' as const, surface }
							: { type: 'register-surface' as const, surface, windowId: CANONICAL_WINDOW_ID },
					]),
			{ type: 'set-mobile-presentation', activeId: surface.id, returnStack },
		]),
	);
	controller.presentSurface(surface.id);
	await tick();
}

describe('surface kind on desktop', () => {
	it.each(singletonKindCases)(
		'$kind follows the workspace project only as a project-bound singleton',
		({ kind, desktopScope }) => {
			expect(isProjectSingletonKind(kind)).toBe(desktopScope === 'workspace-project');
		},
	);
});

describe.each(SURFACE_KINDS_UNDER_TEST)('%s between desktop and phone width', (kind) => {
	const surface = surfaceOfKind(kind);

	it('stays open when the phone width is entered and left again', async () => {
		const initial = snapshotWithOpenDesktopSurface(surface);
		const windowBefore = windowIdOfSurface(initial.desktopRoot, surface.id);
		const { controller, layout, singletons } = presentationHarness({ initial });
		controller.lastFocusedSurfaceId = surface.id;

		await controller.enterMobilePresentation();
		expect(layout.snapshot.mobileActiveSurfaceId).toBe(surface.id);

		await controller.exitMobilePresentation();

		expect(layout.snapshot.surfaces[surface.id]).toEqual(initial.surfaces[surface.id]);
		expect(windowIdOfSurface(layout.snapshot.desktopRoot, surface.id)).toBe(windowBefore);
		expect(singletons.disposeSurface).not.toHaveBeenCalled();
	});
});

describe('surface kinds opened at phone width', () => {
	it.each(kindCases)(
		'$kind closes when the desktop width returns: $closesOnDesktopReturn',
		async ({ kind, closesOnDesktopReturn }) => {
			const surface = surfaceOfKind(kind);
			const { controller, layout, singletons } = presentationHarness({ isMobile: true });
			await openOnPhone(controller, layout, surface);
			expect(layout.snapshot.mobileActiveSurfaceId).toBe(surface.id);
			const opened = layout.snapshot.surfaces[surface.id];

			await controller.exitMobilePresentation();

			if (closesOnDesktopReturn) {
				expect(layout.surface(surface.id)).toBeNull();
			} else {
				expect(layout.snapshot.surfaces[surface.id]).toEqual(opened);
				const inWindow = windowIdOfSurface(layout.snapshot.desktopRoot, surface.id) !== null;
				const inDialog = layout.snapshot.dialogFileSurfaceId === surface.id;
				expect(inWindow || inDialog).toBe(true);
			}
			if (!isSingletonKind(kind) || !closesOnDesktopReturn) {
				expect(singletons.disposeSurface).not.toHaveBeenCalledWith(kind);
			} else {
				expect(singletons.disposeSurface).toHaveBeenCalledWith(kind);
			}
		},
	);

	it('hands a workflow run to the first window, which keeps it while it holds no conversation', async () => {
		const run = workflowRunSurface('run-edge');
		const { controller, layout } = presentationHarness({
			isMobile: true,
			initial: reduceWorkspaceLayout(canonicalWorkspaceSnapshot(), [
				{
					type: 'register-surface',
					surface: { id: 'terminal:edge', type: 'terminal', terminalId: 'edge' },
					windowId: CANONICAL_WINDOW_ID,
				},
				{
					type: 'open-chat-in-new-window',
					chatId: 'chat-edge',
					targetWindowId: CANONICAL_WINDOW_ID,
					edge: 'right',
					newWindowId: 'window-edge',
					partitionId: 'partition-edge',
				},
				{ type: 'remove-surface', surfaceId: CANONICAL_CHAT_SURFACE_ID },
			]),
		});
		await openOnPhone(controller, layout, run);

		await controller.exitMobilePresentation();

		expect(windowIdOfSurface(layout.snapshot.desktopRoot, run.id)).toBe(CANONICAL_WINDOW_ID);
	});

	it.each(leaveCases)(
		'$kind after the user leaves it on the phone: $phoneRetention',
		async ({ kind, phoneRetention }) => {
			const surface = surfaceOfKind(kind);
			const { controller, layout } = presentationHarness({
				isMobile: true,
				initial: snapshotWithSecondChat(),
			});
			await openOnPhone(controller, layout, surface);
			const opened = layout.snapshot.surfaces[surface.id];

			await controller.focusChat();

			expect(layout.snapshot.mobileActiveSurfaceId).toBe(CANONICAL_CHAT_SURFACE_ID);
			if (phoneRetention === 'kept') {
				expect(layout.snapshot.surfaces[surface.id]).toEqual(opened);
				return;
			}
			expect(layout.surface(surface.id)).toBeNull();
			await openOnPhone(controller, layout, surface);
			expect(layout.snapshot.mobileActiveSurfaceId).toBe(surface.id);
		},
	);
});

describe('Return targets on the phone', () => {
	it.each(returnTargetCases)(
		'$kind records the surface it was opened from: $recordsReturnTarget',
		async ({ kind, recordsReturnTarget }) => {
			const { controller, layout } = presentationHarness({ isMobile: true });
			await openOnPhone(controller, layout, opener);
			const surface = surfaceOfKind(kind);
			if (surface.type === 'singleton') await openOnPhone(controller, layout, surface);
			const returnStack =
				surface.type === 'singleton'
					? layout.snapshot.mobileReturnStack
					: controller.returnStackForTransient(surface);

			const recorded = returnStack.some((target) => target.invokerSurfaceId === opener.id);
			expect(recorded).toBe(recordsReturnTarget);
		},
	);
});

describe('Back on the phone', () => {
	it.each(frameHeaderCases)(
		'Back from $kind returns to the surface that opened it: $recordsReturnTarget',
		async ({ kind, recordsReturnTarget }) => {
			const { controller, layout } = presentationHarness({ isMobile: true });
			await openOnPhone(controller, layout, opener);
			await openOnPhone(controller, layout, surfaceOfKind(kind));

			await controller.mobileBack();

			expect(layout.snapshot.mobileActiveSurfaceId).toBe(
				recordsReturnTarget ? opener.id : CANONICAL_CHAT_SURFACE_ID,
			);
		},
	);
});
