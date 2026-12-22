import { describe, expect, test } from 'vitest';
import {
	CANONICAL_CHAT_SURFACE_ID,
	CANONICAL_FILES_SURFACE_ID,
	canonicalWorkspaceSnapshot,
} from '../canonical-layout';
import { findWorkspaceChatPlacement } from '../workspace-chat-placement';
import { reduceWorkspaceLayout } from '../workspace-layout.svelte';
import {
	chatViewSurfaceId,
	portableSingletonDescriptor,
	workflowRunSurface,
	type WorkspaceLayoutMutation,
	type WorkspaceLayoutSnapshot,
	type WorkspaceWindowId,
} from '../surface-types';
import {
	WorkspaceRunPlacementService,
	findWorkspaceRunPlacement,
	resolveWorkspaceRunSwap,
} from '../workspace-run-placement';
import { collectWindowNodes } from '../window-tree';
import { createPlacementHarness } from './placement-test-harness';

const RUN_A = workflowRunSurface('run-a');
const RUN_B = workflowRunSurface('run-b');
const GIT = portableSingletonDescriptor('git');
const MAIN_CHAT = CANONICAL_CHAT_SURFACE_ID;
const FILES_CHAT = chatViewSurfaceId('window-files');

function layoutWith(...mutations: WorkspaceLayoutMutation[]): WorkspaceLayoutSnapshot {
	return reduceWorkspaceLayout(canonicalWorkspaceSnapshot(), [
		{ type: 'set-window-chat', windowId: 'window-main', chatId: 'chat-a' },
		...mutations,
	]);
}

function runPlacedInFilesWindow(runActive: boolean): WorkspaceLayoutSnapshot {
	return layoutWith(
		{ type: 'register-surface', surface: RUN_A, windowId: 'window-files' },
		{
			type: 'activate-window-tab',
			windowId: 'window-files',
			surfaceId: runActive ? RUN_A.id : CANONICAL_FILES_SURFACE_ID,
		},
	);
}

function windowTabs(snapshot: WorkspaceLayoutSnapshot, windowId: WorkspaceWindowId) {
	const workspaceWindow = collectWindowNodes(snapshot.desktopRoot).find(
		(candidate) => candidate.id === windowId,
	);
	if (!workspaceWindow) throw new Error(`Missing test window: ${windowId}`);
	return workspaceWindow.tabs;
}

const owningSource = {
	sourceSurfaceId: MAIN_CHAT,
	sourceChatId: 'chat-a',
	windowId: 'window-main' as const,
	mobile: false,
	isCurrent: () => true,
};

describe('openOwningRun', () => {
	test('replaces the presented source Chat with an unopened run in the same tab slot', async () => {
		const initial = layoutWith({ type: 'register-surface', surface: GIT, windowId: 'window-main' });
		const harness = createPlacementHarness({ initial });
		const service = new WorkspaceRunPlacementService(harness.deps);

		await expect(
			service.openOwningRun({ ...owningSource, runId: 'run-a', swap: true }),
		).resolves.toBe(RUN_A.id);
		expect(windowTabs(harness.snapshot, 'window-main')).toEqual({
			order: [RUN_A.id, GIT.id],
			activeId: RUN_A.id,
			mru: [RUN_A.id, GIT.id],
		});
		expect(harness.snapshot.surfaces[MAIN_CHAT]).toBeUndefined();
		expect(findWorkspaceChatPlacement(harness.snapshot, 'chat-a')).toBeNull();
		expect(harness.snapshot.mobileActiveSurfaceId).toBe(RUN_A.id);
		expect(harness.transfers).toEqual([]);
		expect(harness.present).toHaveBeenCalledWith(RUN_A.id);
	});

	test.each([true, false])(
		'focuses a run placed elsewhere when swap is off (run tab active: %s)',
		async (runActive) => {
			const harness = createPlacementHarness({ initial: runPlacedInFilesWindow(runActive) });
			const service = new WorkspaceRunPlacementService(harness.deps);

			await expect(
				service.openOwningRun({ ...owningSource, runId: 'run-a', swap: false }),
			).resolves.toBe(RUN_A.id);
			expect(windowTabs(harness.snapshot, 'window-files').activeId).toBe(RUN_A.id);
			expect(findWorkspaceChatPlacement(harness.snapshot, 'chat-a')?.windowId).toBe('window-main');
			expect(harness.transfers).toEqual([]);
		},
	);

	test.each([true, false])(
		'swaps a run placed elsewhere into the source window (run tab active: %s)',
		async (runActive) => {
			const harness = createPlacementHarness({ initial: runPlacedInFilesWindow(runActive) });
			const service = new WorkspaceRunPlacementService(harness.deps);

			await expect(
				service.openOwningRun({ ...owningSource, runId: 'run-a', swap: true }),
			).resolves.toBe(RUN_A.id);
			expect(windowTabs(harness.snapshot, 'window-main')).toEqual({
				order: [RUN_A.id],
				activeId: RUN_A.id,
				mru: [RUN_A.id],
			});
			expect(windowTabs(harness.snapshot, 'window-files')).toEqual({
				order: [CANONICAL_FILES_SURFACE_ID, FILES_CHAT],
				activeId: runActive ? FILES_CHAT : CANONICAL_FILES_SURFACE_ID,
				mru: runActive
					? [FILES_CHAT, CANONICAL_FILES_SURFACE_ID]
					: [CANONICAL_FILES_SURFACE_ID, FILES_CHAT],
			});
			expect(harness.snapshot.surfaces[FILES_CHAT]).toEqual({
				id: FILES_CHAT,
				type: 'chat',
				chatId: 'chat-a',
			});
			expect(harness.transfers).toEqual([
				{ sourceSurfaceId: MAIN_CHAT, destinationSurfaceId: FILES_CHAT, chatId: 'chat-a' },
			]);
			expect(harness.present).toHaveBeenCalledWith(RUN_A.id);
		},
	);

	test('keeps the source Chat and focuses the run when the run window is reserved', async () => {
		const harness = createPlacementHarness({ initial: runPlacedInFilesWindow(true) });
		harness.deps.windowReservations.add('window-files');
		const service = new WorkspaceRunPlacementService(harness.deps);

		await expect(
			service.openOwningRun({ ...owningSource, runId: 'run-a', swap: true }),
		).resolves.toBe(RUN_A.id);
		expect(findWorkspaceChatPlacement(harness.snapshot, 'chat-a')?.windowId).toBe('window-main');
		expect(windowTabs(harness.snapshot, 'window-files').order).toEqual([
			CANONICAL_FILES_SURFACE_ID,
			RUN_A.id,
		]);
		expect(harness.transfers).toEqual([]);
	});

	test('leaves the layout untouched while the source conversation is reserved', async () => {
		const initial = layoutWith();
		const harness = createPlacementHarness({ initial });
		harness.deps.surfaceReservations.add(MAIN_CHAT);
		const service = new WorkspaceRunPlacementService(harness.deps);

		await expect(
			service.openOwningRun({ ...owningSource, runId: 'run-a', swap: true }),
		).resolves.toBe(RUN_A.id);
		expect(harness.snapshot).toBe(initial);
	});

	test('replaces the mobile screen without duplicating the run or touching the desktop layout', async () => {
		const harness = createPlacementHarness({ initial: layoutWith(), mobile: true });
		const service = new WorkspaceRunPlacementService(harness.deps);
		const request = { ...owningSource, mobile: true, runId: 'run-a', swap: true };

		await expect(service.openOwningRun(request)).resolves.toBe(RUN_A.id);
		expect(harness.snapshot.mobileActiveSurfaceId).toBe(RUN_A.id);
		await expect(service.openOwningRun(request)).resolves.toBeNull();

		harness.publish([{ type: 'set-mobile-presentation', activeId: MAIN_CHAT, returnStack: [] }]);
		await expect(service.openOwningRun(request)).resolves.toBe(RUN_A.id);
		expect(harness.snapshot.mobileActiveSurfaceId).toBe(RUN_A.id);
		expect(harness.snapshot.mobileOnlySurfaceIds).toEqual([RUN_A.id]);
		expect(findWorkspaceChatPlacement(harness.snapshot, 'chat-a')?.windowId).toBe('window-main');
		expect(harness.transfers).toEqual([]);
	});

	test('does not duplicate a run already placed on the desktop when shown on mobile', async () => {
		const harness = createPlacementHarness({ initial: runPlacedInFilesWindow(true), mobile: true });
		const service = new WorkspaceRunPlacementService(harness.deps);

		await expect(
			service.openOwningRun({ ...owningSource, mobile: true, runId: 'run-a', swap: true }),
		).resolves.toBe(RUN_A.id);
		expect(harness.snapshot.mobileActiveSurfaceId).toBe(RUN_A.id);
		expect(harness.snapshot.mobileOnlySurfaceIds).toEqual([]);
	});

	test('rejects without moving anything when publication fails', async () => {
		const initial = runPlacedInFilesWindow(true);
		const harness = createPlacementHarness({ initial, failPublication: true });
		const service = new WorkspaceRunPlacementService(harness.deps);

		await expect(
			service.openOwningRun({ ...owningSource, runId: 'run-a', swap: true }),
		).rejects.toThrow('Layout publication failed');
		expect(harness.snapshot).toBe(initial);
	});
});

describe('stale owning-run requests', () => {
	const inactiveSource = [
		{ type: 'register-surface' as const, surface: GIT, windowId: 'window-main' as const },
		{
			type: 'activate-window-tab' as const,
			windowId: 'window-main' as const,
			surfaceId: GIT.id,
		},
	];
	test.each([
		{ name: 'another tab is active in the source window', initial: layoutWith(...inactiveSource) },
		{
			name: 'the source window shows another Chat',
			initial: layoutWith({ type: 'set-window-chat', windowId: 'window-main', chatId: 'chat-c' }),
		},
	])('resolves null without publishing when $name', async ({ initial }) => {
		const harness = createPlacementHarness({ initial });
		const service = new WorkspaceRunPlacementService(harness.deps);

		await expect(
			service.openOwningRun({ ...owningSource, runId: 'run-a', swap: true }),
		).resolves.toBeNull();
		expect(harness.snapshot).toBe(initial);
		expect(harness.transfers).toEqual([]);
	});

	test('resolves null when the request is no longer current', async () => {
		const initial = layoutWith();
		const harness = createPlacementHarness({ initial });
		const service = new WorkspaceRunPlacementService(harness.deps);

		await expect(
			service.openOwningRun({
				...owningSource,
				runId: 'run-a',
				swap: true,
				isCurrent: () => false,
			}),
		).resolves.toBeNull();
		expect(harness.snapshot).toBe(initial);
	});

	test('resolves null when the presentation mode changed or the source is not the mobile screen', async () => {
		const switchedMode = createPlacementHarness({ initial: layoutWith(), mobile: true });
		await expect(
			new WorkspaceRunPlacementService(switchedMode.deps).openOwningRun({
				...owningSource,
				runId: 'run-a',
				swap: true,
			}),
		).resolves.toBeNull();
		expect(switchedMode.snapshot.mobileActiveSurfaceId).toBe(MAIN_CHAT);

		const otherScreen = createPlacementHarness({
			initial: layoutWith({
				type: 'set-mobile-presentation',
				activeId: CANONICAL_FILES_SURFACE_ID,
				returnStack: [],
			}),
			mobile: true,
		});
		await expect(
			new WorkspaceRunPlacementService(otherScreen.deps).openOwningRun({
				...owningSource,
				mobile: true,
				runId: 'run-a',
				swap: true,
			}),
		).resolves.toBeNull();
		expect(otherScreen.snapshot.mobileActiveSurfaceId).toBe(CANONICAL_FILES_SURFACE_ID);
	});
});

describe('openWorkflowSurface', () => {
	test('focuses a run placed in another window instead of moving it', async () => {
		const harness = createPlacementHarness({ initial: runPlacedInFilesWindow(false) });
		const service = new WorkspaceRunPlacementService(harness.deps);

		await service.openWorkflowSurface(RUN_A, 'window-main');
		expect(windowTabs(harness.snapshot, 'window-files').activeId).toBe(RUN_A.id);
		expect(findWorkspaceChatPlacement(harness.snapshot, 'chat-a')?.windowId).toBe('window-main');
	});

	test('reselects a placed run in place without reordering and respects a reserved owner window', async () => {
		const initial = reduceWorkspaceLayout(canonicalWorkspaceSnapshot(), [
			{ type: 'register-surface', surface: RUN_A, windowId: 'window-main' },
			{ type: 'register-surface', surface: GIT, windowId: 'window-main' },
			{ type: 'activate-window-tab', windowId: 'window-main', surfaceId: GIT.id },
		]);
		const harness = createPlacementHarness({ initial });
		const service = new WorkspaceRunPlacementService(harness.deps);

		await service.openWorkflowSurface(RUN_A, 'window-main');
		expect(windowTabs(harness.snapshot, 'window-main')).toEqual({
			order: [RUN_A.id, GIT.id],
			activeId: RUN_A.id,
			mru: [RUN_A.id, GIT.id],
		});

		harness.publish([{ type: 'activate-window-tab', windowId: 'window-main', surfaceId: GIT.id }]);
		harness.deps.windowReservations.add('window-main');
		await service.openWorkflowSurface(RUN_A, 'window-files');
		expect(windowTabs(harness.snapshot, 'window-main').activeId).toBe(GIT.id);
	});

	test('replaces the run shown in the target window', async () => {
		const initial = reduceWorkspaceLayout(canonicalWorkspaceSnapshot(), [
			{ type: 'register-surface', surface: RUN_A, windowId: 'window-main' },
		]);
		const harness = createPlacementHarness({ initial });
		const service = new WorkspaceRunPlacementService(harness.deps);

		await service.openWorkflowSurface(RUN_B, 'window-main');
		expect(windowTabs(harness.snapshot, 'window-main').order).toEqual([RUN_B.id]);
		expect(harness.snapshot.surfaces[RUN_A.id]).toBeUndefined();
	});

	test('moves a mobile-only run into the target window, replacing its conversation', async () => {
		const initial = layoutWith({ type: 'register-surface', surface: RUN_A });
		expect(initial.mobileOnlySurfaceIds).toEqual([RUN_A.id]);
		const harness = createPlacementHarness({ initial });
		const service = new WorkspaceRunPlacementService(harness.deps);

		await service.openWorkflowSurface(RUN_A, 'window-main');
		expect(windowTabs(harness.snapshot, 'window-main').order).toEqual([RUN_A.id]);
		expect(windowTabs(harness.snapshot, 'window-main').activeId).toBe(RUN_A.id);
		expect(harness.snapshot.mobileOnlySurfaceIds).toEqual([]);
	});

	test('leaves the layout untouched while the target conversation is reserved', async () => {
		const initial = layoutWith();
		const harness = createPlacementHarness({ initial });
		harness.deps.surfaceReservations.add(MAIN_CHAT);
		const service = new WorkspaceRunPlacementService(harness.deps);

		await service.openWorkflowSurface(RUN_B, 'window-main');
		expect(harness.snapshot).toBe(initial);
	});
});

describe('run placement helpers', () => {
	test('finds a run in a window, as a mobile-only surface, or not at all', () => {
		expect(findWorkspaceRunPlacement(layoutWith(), 'run-a')).toBeNull();
		expect(findWorkspaceRunPlacement(runPlacedInFilesWindow(true), 'run-a')).toEqual({
			surfaceId: RUN_A.id,
			windowId: 'window-files',
		});
		expect(
			findWorkspaceRunPlacement(layoutWith({ type: 'register-surface', surface: RUN_A }), 'run-a'),
		).toEqual({ surfaceId: RUN_A.id, windowId: null });
	});

	test('offers a swap only for a run in another window and a presented source Chat', () => {
		expect(resolveWorkspaceRunSwap(layoutWith(), 'run-a', 'window-main')).toBeNull();
		expect(
			resolveWorkspaceRunSwap(
				layoutWith({ type: 'register-surface', surface: RUN_A }),
				'run-a',
				'window-main',
			),
		).toBeNull();
		expect(
			resolveWorkspaceRunSwap(runPlacedInFilesWindow(true), 'run-a', 'window-files'),
		).toBeNull();
		expect(resolveWorkspaceRunSwap(runPlacedInFilesWindow(true), 'run-a', 'window-main')).toEqual({
			source: { surfaceId: RUN_A.id, windowId: 'window-files' },
			destination: { surfaceId: MAIN_CHAT, windowId: 'window-main' },
			displacedChatId: 'chat-a',
		});

		const sourceInactive = layoutWith(
			{ type: 'register-surface', surface: GIT, windowId: 'window-main' },
			{ type: 'activate-window-tab', windowId: 'window-main', surfaceId: GIT.id },
		);
		expect(resolveWorkspaceRunSwap(sourceInactive, 'run-a', 'window-main')).toBeNull();
	});
});
