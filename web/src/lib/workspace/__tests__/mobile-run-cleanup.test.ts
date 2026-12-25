import { createPlacementHarness } from './placement-test-harness.js';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { tick } from 'svelte';
import type { WorkflowRunDetail } from '$shared/workflow-types';
import {
	outstanding,
	pendingDecision,
	reviewLoopTrace,
} from '$lib/workflows/__tests__/workflow-fixtures.js';
import { workflowWorkspaceHarness } from '$lib/workflows/__tests__/workflow-workspace-harness.js';
import { CANONICAL_CHAT_SURFACE_ID, canonicalWorkspaceSnapshot } from '../canonical-layout.js';
import {
	portableSingletonDescriptor,
	singletonSurfaceId,
	workflowRunSurface,
	type WorkspaceLayoutSnapshot,
	type WorkspaceWindowId,
} from '../surface-types.js';
import { createWorkspaceLayoutStore, reduceWorkspaceLayout } from '../workspace-layout.svelte.js';
import { WorkspaceTransitionArbiter } from '../workspace-transition-arbiter.js';
import { WorkspaceInteractionGate } from '../workspace-interaction-gate.svelte.js';
import { TransientLayerRegistry } from '../transient-layers.svelte.js';
import { WorkspacePresentationController } from '../workspace-presentation-controller.svelte.js';
import { WorkspaceRunPlacementService } from '../placement/workspace-run-placement.js';
import { collectWindowNodes, windowNodeById } from '../window-tree.js';
import type { WorkspaceContext } from '../workspace-context.svelte.js';
import { resolveUnmeasuredWorkspaceSplit } from './workspace-geometry-test-fixtures.js';

const RUN_A = workflowRunSurface('run-a');
const RUN_B = workflowRunSurface('run-b');
const RUN_C = workflowRunSurface('run-c');
const GIT_HISTORY = portableSingletonDescriptor('git-history');
const FILE_NOTES = { id: 'file:notes', type: 'file' as const, fileSessionId: 'notes' };

function runDetail(runId: string): WorkflowRunDetail {
	return {
		run: {
			runId,
			name: `Synthetic run ${runId}`,
			status: 'awaiting-decision',
			archived: false,
			bundleDigest: 'sha256:synthetic-review',
			journalVersion: 3,
			isDraftTest: false,
			origin: { kind: 'manual' },
			createdAt: '2026-12-11T00:00:00Z',
			updatedAt: '2026-12-11T00:00:00Z',
		},
		inputs: {},
		launchTarget: { executorId: 'local', projectPath: '/project-a', agentId: 'claude' },
		launchBudget: { maxLaunches: 5 },
		budget: { launchesUsed: 1, maxLaunches: 5 },
		trace: reviewLoopTrace().slice(0, 2),
		pending: [pendingDecision('op-review-1', 1)],
		outstanding: outstanding(),
	};
}

function chatContext(chatId = 'chat-a', projectPath = '/project-a'): WorkspaceContext {
	return {
		target: { kind: 'chat', chatId, executorId: 'local', projectPath },
		executorId: 'local',
		chatId,
		projectPath,
	};
}

const cleanups: Array<() => void> = [];

afterEach(() => {
	while (cleanups.length > 0) cleanups.pop()?.();
});

function createMobileHarness(initial?: WorkspaceLayoutSnapshot) {
	const base =
		initial ??
		reduceWorkspaceLayout(canonicalWorkspaceSnapshot(), [
			{ type: 'set-window-chat', windowId: 'window-main', chatId: 'chat-a' },
		]);
	const layout = createWorkspaceLayoutStore(base);
	const workflowHarness = workflowWorkspaceHarness();
	workflowHarness.deps.runApi.getRun = async (runId) => runDetail(runId);
	workflowHarness.workspace.setOwner('owner');
	cleanups.push(() => workflowHarness.workspace.destroy());
	const workflows = workflowHarness.workspace;

	const workspaceContext: { current: WorkspaceContext | null } = { current: chatContext() };
	let routeIdentity = '/chat/chat-a';
	const appShell = { isMobile: true, requestComposerFocus: vi.fn() };
	const workspaceInteractionGate = new WorkspaceInteractionGate();
	const presentation = new WorkspacePresentationController({
		arbiter: new WorkspaceTransitionArbiter(layout, layout),
		terminals: { prepareRendererTransfer: vi.fn() },
		workspaceContext,
		appShell,
		workspaceInteractionGate,
		transientLayers: new TransientLayerRegistry(workspaceInteractionGate),
		files: { get: () => null },
		workflows,
		singletons: { disposeSurface: vi.fn(), setPresentationVisible: vi.fn() },
		getRouteIdentity: () => routeIdentity,
	});
	const surfaceReservations = new Set<string>();
	const windowReservations = new Set<WorkspaceWindowId>();
	const runPlacement = new WorkspaceRunPlacementService({
		...createPlacementHarness({ initial: base }).deps,
		layout,
		isSurfaceReserved: (id) => surfaceReservations.has(id),
		isWindowReserved: (id) => windowReservations.has(id),
		isMobile: () => presentation.isMobile,
		cancelDrag: () => workspaceInteractionGate.cancelBeforeInertTransition(),
		focusSurface: (surfaceId) => presentation.focusSurface(surfaceId, surfaceReservations),
		resolveWindow: (snapshot, preferred) =>
			preferred && windowNodeById(snapshot.desktopRoot, preferred)
				? preferred
				: collectWindowNodes(snapshot.desktopRoot)[0].id,
		commit: (mutations) => presentation.commit(mutations),
		commitWithPresentationTarget: (mutations, resolveTarget, options) =>
			presentation.commitWithPresentationTarget(mutations, resolveTarget, options),
		prepareChatSurfaceTransfer: () => null,
		resolveSplitAdmission: resolveUnmeasuredWorkspaceSplit,
		returnStackForTransient: (surface) => presentation.returnStackForTransient(surface),
		present: (surfaceId) => presentation.presentSurface(surfaceId),
	});

	return {
		layout,
		presentation,
		runPlacement,
		workflows,
		views: workflowHarness.views,
		appShell,
		showChatOnMobile: () =>
			presentation.commit([
				{
					type: 'set-mobile-presentation',
					activeId: CANONICAL_CHAT_SURFACE_ID,
					returnStack: [],
				},
			]),
		openOwningRunMobile: (runId: string) =>
			runPlacement.openOwningRun({
				runId,
				sourceSurfaceId: CANONICAL_CHAT_SURFACE_ID,
				sourceChatId: 'chat-a',
				windowId: 'window-main',
				mobile: true,
				swap: true,
				isCurrent: () => true,
			}),
		setRouteContext: (nextRouteIdentity: string, context: WorkspaceContext | null) => {
			routeIdentity = nextRouteIdentity;
			workspaceContext.current = context;
		},
	};
}

describe('reduceWorkspaceLayout mobile-only run pruning', () => {
	function snapshotWithRuns() {
		return reduceWorkspaceLayout(canonicalWorkspaceSnapshot(), [
			{ type: 'set-window-chat', windowId: 'window-main', chatId: 'chat-a' },
			{ type: 'register-surface', surface: RUN_A },
			{ type: 'register-surface', surface: RUN_B },
			{ type: 'register-surface', surface: RUN_C },
			{
				type: 'register-surface',
				surface: workflowRunSurface('run-desktop'),
				windowId: 'window-files',
			},
			{ type: 'register-surface', surface: GIT_HISTORY },
			{ type: 'register-surface', surface: FILE_NOTES },
		]);
	}

	it('prunes only unreferenced mobile-only runs using final normalized active and stack', () => {
		const snapshot = snapshotWithRuns();
		const backEntry = {
			invokerSurfaceId: RUN_B.id,
			invokerHost: 'mobile' as const,
			chatId: 'chat-a',
			projectPath: '/project-a',
			routeIdentity: '/chat/chat-a',
		};

		const next = reduceWorkspaceLayout(snapshot, [
			{
				type: 'set-mobile-presentation',
				activeId: RUN_C.id,
				returnStack: [{ ...backEntry, invokerSurfaceId: RUN_C.id }],
			},
			{
				type: 'set-mobile-presentation',
				activeId: RUN_A.id,
				returnStack: [backEntry, backEntry],
			},
		]);

		expect(next.mobileActiveSurfaceId).toBe(RUN_A.id);
		expect(next.mobileReturnStack).toHaveLength(1);
		expect(next.mobileOnlySurfaceIds).toEqual([RUN_A.id, RUN_B.id, GIT_HISTORY.id, FILE_NOTES.id]);
		expect(next.surfaces[RUN_C.id]).toBeUndefined();
		expect(windowNodeById(next.desktopRoot, 'window-files')?.tabs.order).toContain(
			'workflow-run:run-desktop',
		);
	});

	it('does not prune mobile-only runs when no set-mobile-presentation mutation is applied', () => {
		const snapshot = snapshotWithRuns();
		const untouched = reduceWorkspaceLayout(snapshot, [
			{ type: 'set-fullscreen-window', windowId: 'window-main' },
		]);

		expect(untouched.mobileOnlySurfaceIds).toEqual(snapshot.mobileOnlySurfaceIds);
		expect(untouched.surfaces[RUN_C.id]).toEqual(RUN_C);
	});

	it('never removes the last conversation surface when pruning', () => {
		const withoutMain = reduceWorkspaceLayout(canonicalWorkspaceSnapshot(), [
			{ type: 'register-surface', surface: RUN_A },
			{ type: 'close-window', windowId: 'window-main' },
		]);
		const next = reduceWorkspaceLayout(withoutMain, [
			{
				type: 'set-mobile-presentation',
				activeId: singletonSurfaceId('files'),
				returnStack: [],
			},
		]);

		expect(next.surfaces[RUN_A.id]).toEqual(RUN_A);
		expect(next.mobileOnlySurfaceIds).toEqual([RUN_A.id]);
	});
});

describe('mobile workflow run session cleanup', () => {
	it('keeps intentional Back entries while switching and releases runs as Back unwinds', async () => {
		const { layout, presentation, runPlacement, workflows } = createMobileHarness();
		const desktopBefore = layout.snapshot.desktopRoot;

		await runPlacement.openWorkflowSurface(RUN_A, 'window-main');
		expect(layout.snapshot.mobileActiveSurfaceId).toBe(RUN_A.id);
		expect(layout.snapshot.mobileOnlySurfaceIds).toEqual([RUN_A.id]);
		const sessionA = workflows.run('run-a');
		expect(sessionA).not.toBeNull();

		await runPlacement.openWorkflowSurface(RUN_B, 'window-main');
		expect(layout.snapshot.mobileActiveSurfaceId).toBe(RUN_B.id);
		expect(layout.snapshot.mobileOnlySurfaceIds).toEqual([RUN_A.id, RUN_B.id]);
		expect(workflows.run('run-a')).toBe(sessionA);
		const sessionB = workflows.run('run-b')!;
		expect(sessionB).not.toBeNull();
		const disposeA = vi.spyOn(sessionA!, 'dispose');
		const disposeB = vi.spyOn(sessionB, 'dispose');

		await presentation.mobileBack();
		await tick();

		expect(layout.snapshot.mobileActiveSurfaceId).toBe(RUN_A.id);
		expect(layout.snapshot.mobileOnlySurfaceIds).toEqual([RUN_A.id]);
		expect(layout.surface(RUN_B.id)).toBeNull();
		expect(disposeB).toHaveBeenCalledOnce();
		expect(workflows.run('run-b')).toBeNull();
		expect(workflows.run('run-a')).toBe(sessionA);
		expect(disposeA).not.toHaveBeenCalled();
		expect(layout.snapshot.desktopRoot).toEqual(desktopBefore);

		await presentation.mobileBack();
		await tick();

		expect(layout.snapshot.mobileActiveSurfaceId).toBe(CANONICAL_CHAT_SURFACE_ID);
		expect(layout.snapshot.mobileOnlySurfaceIds).toEqual([]);
		expect(layout.surface(RUN_A.id)).toBeNull();
		expect(disposeA).toHaveBeenCalledOnce();
		expect(workflows.run('run-a')).toBeNull();
		expect(layout.snapshot.desktopRoot).toEqual(desktopBefore);
	});

	it('reopens a mobile-only run queued behind Back and still returns to chat on Back', async () => {
		const { layout, presentation, runPlacement, workflows } = createMobileHarness();
		const desktopBefore = layout.snapshot.desktopRoot;

		await runPlacement.openWorkflowSurface(RUN_A, 'window-main');
		expect(layout.snapshot.mobileActiveSurfaceId).toBe(RUN_A.id);
		expect(layout.snapshot.mobileOnlySurfaceIds).toEqual([RUN_A.id]);
		const first = workflows.run('run-a')!;
		await first.refresh();
		const decision = { choice: 'changes_requested', fields: { feedback: 'Synthetic' } };
		first.saveDecisionDraft('op-review-1', decision);

		const backing = presentation.mobileBack();
		const reopening = runPlacement.openWorkflowSurface(RUN_A, 'window-main');
		await Promise.all([backing, reopening]);

		expect(layout.snapshot.mobileActiveSurfaceId).toBe(RUN_A.id);
		expect(layout.surface(RUN_A.id)).toEqual(RUN_A);
		expect(layout.snapshot.mobileOnlySurfaceIds).toEqual([RUN_A.id]);
		expect(layout.snapshot.desktopRoot).toEqual(desktopBefore);
		const reopened = workflows.run('run-a')!;
		expect(reopened).not.toBe(first);
		expect(reopened.decisionDraft('op-review-1')).toEqual(decision);

		await presentation.mobileBack();
		await tick();

		expect(layout.snapshot.mobileActiveSurfaceId).toBe(CANONICAL_CHAT_SURFACE_ID);
		expect(layout.snapshot.mobileOnlySurfaceIds).toEqual([]);
		expect(layout.surface(RUN_A.id)).toBeNull();
		expect(layout.snapshot.desktopRoot).toEqual(desktopBefore);
	});

	it('prunes a mobile-only run immediately when switching to a chat with an empty return stack', async () => {
		const { layout, presentation, openOwningRunMobile, workflows, showChatOnMobile } =
			createMobileHarness();
		const desktopBefore = layout.snapshot.desktopRoot;

		await expect(openOwningRunMobile('run-a')).resolves.toBe(RUN_A.id);
		const sessionA = workflows.run('run-a')!;
		const disposeA = vi.spyOn(sessionA, 'dispose');
		expect(sessionA).not.toBeNull();

		await showChatOnMobile();

		expect(layout.snapshot.mobileActiveSurfaceId).toBe(CANONICAL_CHAT_SURFACE_ID);
		expect(layout.snapshot.mobileOnlySurfaceIds).toEqual([]);
		expect(layout.surface(RUN_A.id)).toBeNull();
		expect(disposeA).toHaveBeenCalledOnce();
		expect(workflows.run('run-a')).toBeNull();
		expect(layout.snapshot.desktopRoot).toEqual(desktopBefore);

		await expect(openOwningRunMobile('run-b')).resolves.toBe(RUN_B.id);
		expect(layout.snapshot.mobileOnlySurfaceIds).toEqual([RUN_B.id]);
		expect(workflows.run('run-b')).not.toBeNull();

		await presentation.focusChat();
		expect(layout.snapshot.mobileOnlySurfaceIds).toEqual([]);
		expect(workflows.run('run-b')).toBeNull();

		await expect(openOwningRunMobile('run-c')).resolves.toBe(RUN_C.id);
		expect(layout.snapshot.mobileOnlySurfaceIds).toEqual([RUN_C.id]);
		expect(workflows.run('run-c')).not.toBeNull();
	});

	it('preserves desktop runs, transient views and non-run mobile surfaces when pruning runs', async () => {
		const { layout, presentation, runPlacement, workflows, showChatOnMobile } =
			createMobileHarness();
		const runDesktop = workflowRunSurface('run-desktop');
		const initialDesktop = reduceWorkspaceLayout(layout.snapshot, [
			{ type: 'register-surface', surface: runDesktop, windowId: 'window-files' },
			{ type: 'register-surface', surface: GIT_HISTORY },
			{ type: 'register-surface', surface: FILE_NOTES },
			{ type: 'set-mobile-presentation', activeId: CANONICAL_CHAT_SURFACE_ID, returnStack: [] },
		]);
		layout.publish(layout.revision, initialDesktop);
		workflows.reconcileRunSessions(new Set(['run-desktop']));
		const sessionDesktop = workflows.run('run-desktop');
		expect(sessionDesktop).not.toBeNull();

		await runPlacement.openWorkflowSurface(RUN_A, 'window-main');
		expect(layout.snapshot.mobileOnlySurfaceIds).toEqual([GIT_HISTORY.id, FILE_NOTES.id, RUN_A.id]);

		await showChatOnMobile();
		await runPlacement.openWorkflowSurface(RUN_B, 'window-main');

		expect(layout.surface(RUN_A.id)).toBeNull();
		expect(workflows.run('run-a')).toBeNull();
		expect(layout.snapshot.mobileActiveSurfaceId).toBe(RUN_B.id);
		expect(layout.snapshot.mobileOnlySurfaceIds).toEqual([GIT_HISTORY.id, FILE_NOTES.id, RUN_B.id]);

		await presentation.mobileBack();
		await tick();

		expect(layout.snapshot.mobileActiveSurfaceId).toBe(CANONICAL_CHAT_SURFACE_ID);
		expect(layout.snapshot.mobileOnlySurfaceIds).toEqual([GIT_HISTORY.id, FILE_NOTES.id]);
		expect(layout.surface(GIT_HISTORY.id)).not.toBeNull();
		expect(layout.surface(FILE_NOTES.id)).not.toBeNull();
		expect(layout.surface(runDesktop.id)).not.toBeNull();
		expect(windowNodeById(layout.snapshot.desktopRoot, 'window-files')?.tabs.order).toContain(
			runDesktop.id,
		);
		expect(workflows.run('run-desktop')).toBe(sessionDesktop);
		expect(workflows.run('run-b')).toBeNull();
	});

	it('restores unsent decision drafts and view state via reconcileRunSessions without forgetting the run', async () => {
		const { layout, presentation, runPlacement, workflows, views } = createMobileHarness();

		await runPlacement.openWorkflowSurface(RUN_A, 'window-main');
		const first = workflows.run('run-a')!;
		await first.refresh();
		const decision = { choice: 'changes_requested', fields: { feedback: 'Synthetic' } };
		first.saveDecisionDraft('op-review-1', decision);
		first.setPane('source');
		const disposeSession = vi.spyOn(first, 'dispose');
		const disposeSurface = vi.spyOn(workflows, 'disposeSurface');

		await presentation.mobileBack();
		await tick();

		expect(layout.surface(RUN_A.id)).toBeNull();
		expect(workflows.run('run-a')).toBeNull();
		expect(disposeSession).toHaveBeenCalledOnce();
		expect(disposeSurface).not.toHaveBeenCalled();
		expect(views.get('run-a')?.pane).toBe('source');

		await runPlacement.openWorkflowSurface(RUN_A, 'window-main');

		const reopened = workflows.run('run-a');
		expect(reopened).not.toBeNull();
		expect(reopened).not.toBe(first);
		expect(reopened?.decisionDraft('op-review-1')).toEqual(decision);
		expect(reopened?.pane).toBe('source');
		expect(layout.snapshot.mobileActiveSurfaceId).toBe(RUN_A.id);
		expect(layout.snapshot.mobileOnlySurfaceIds).toEqual([RUN_A.id]);
	});

	it('keeps layout and sessions untouched when a pruning commit fails to publish', async () => {
		const { layout, presentation, runPlacement, workflows } = createMobileHarness();

		await runPlacement.openWorkflowSurface(RUN_A, 'window-main');
		await runPlacement.openWorkflowSurface(RUN_B, 'window-main');
		const sessionA = workflows.run('run-a');
		const sessionB = workflows.run('run-b');
		const before = layout.snapshot;

		const publish = vi.spyOn(layout, 'publish').mockReturnValueOnce(false);
		await expect(presentation.mobileBack()).rejects.toThrow();
		expect(publish).toHaveBeenCalledOnce();
		expect(layout.snapshot).toBe(before);
		expect(layout.snapshot.mobileOnlySurfaceIds).toEqual([RUN_A.id, RUN_B.id]);
		expect(workflows.run('run-a')).toBe(sessionA);
		expect(workflows.run('run-b')).toBe(sessionB);

		vi.spyOn(layout, 'publish').mockReturnValueOnce(false);
		await expect(runPlacement.openWorkflowSurface(RUN_C, 'window-main')).rejects.toThrow();
		expect(layout.snapshot).toBe(before);
		expect(workflows.run('run-a')).toBe(sessionA);
		expect(workflows.run('run-b')).toBe(sessionB);
		expect(workflows.run('run-c')).toBeNull();
	});

	it('unwinds Back targets recorded on a new route and skips pruned runs when falling back', async () => {
		const { layout, presentation, runPlacement, setRouteContext, workflows } =
			createMobileHarness();

		await runPlacement.openWorkflowSurface(RUN_A, 'window-main');
		expect(workflows.run('run-a')).not.toBeNull();

		setRouteContext('/chat/chat-b', chatContext('chat-b', '/project-b'));
		await runPlacement.openWorkflowSurface(RUN_B, 'window-main');
		expect(layout.snapshot.mobileOnlySurfaceIds).toEqual([RUN_A.id, RUN_B.id]);

		await presentation.mobileBack();
		await tick();

		expect(layout.snapshot.mobileActiveSurfaceId).toBe(RUN_A.id);
		expect(layout.snapshot.mobileOnlySurfaceIds).toEqual([RUN_A.id]);
		expect(layout.surface(RUN_B.id)).toBeNull();
		expect(workflows.run('run-b')).toBeNull();
		expect(workflows.run('run-a')).not.toBeNull();

		await presentation.mobileBack();
		await tick();

		expect(layout.snapshot.mobileActiveSurfaceId).toBe(CANONICAL_CHAT_SURFACE_ID);
		expect(layout.snapshot.mobileOnlySurfaceIds).toEqual([]);
		expect(layout.surface(RUN_A.id)).toBeNull();
		expect(workflows.run('run-a')).toBeNull();
	});
});
