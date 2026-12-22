import { describe, expect, test, vi } from 'vitest';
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
} from '../workspace-run-placement';
import { collectWindowNodes, windowIdOfSurface } from '../window-tree';
import { WorkspaceSplitBlockedError } from '../workspace-split-blocked-error';
import { createPlacementHarness } from './placement-test-harness';
import { allowWorkspaceSplit } from './workspace-geometry-test-fixtures';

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

	test.each([
		{ name: 'the request is no longer current', stale: { isCurrent: () => false } },
		{
			name: 'another tab became active in the source window',
			stale: {
				inactive: [
					{ type: 'register-surface' as const, surface: GIT, windowId: 'window-main' as const },
					{
						type: 'activate-window-tab' as const,
						windowId: 'window-main' as const,
						surfaceId: GIT.id,
					},
				],
			},
		},
	])('resolves null without swapping an already placed run when $name', async ({ stale }) => {
		const initial = reduceWorkspaceLayout(runPlacedInFilesWindow(true), stale.inactive ?? []);
		const harness = createPlacementHarness({ initial });
		const service = new WorkspaceRunPlacementService(harness.deps);

		await expect(
			service.openOwningRun({
				...owningSource,
				runId: 'run-a',
				swap: true,
				isCurrent: stale.isCurrent ?? (() => true),
			}),
		).resolves.toBeNull();

		expect(harness.snapshot).toBe(initial);
		expect(harness.transfers).toEqual([]);
		expect(harness.present).not.toHaveBeenCalled();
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

describe('findWorkspaceRunPlacement', () => {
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
});

const CHAT_A = { kind: 'chat', chatId: 'chat-a' } as const;
const RUN_B_ID = { kind: 'run', runId: 'run-b' } as const;

describe('sidebar run drop in a window', () => {
	test('replaces the Chat shown in the dropped-on window with an unopened run', async () => {
		const initial = layoutWith({ type: 'register-surface', surface: GIT, windowId: 'window-main' });
		const harness = createPlacementHarness({ initial });
		const service = new WorkspaceRunPlacementService(harness.deps);

		await expect(service.showInWindow('run-a', 'window-main')).resolves.toBe(RUN_A.id);

		expect(windowTabs(harness.snapshot, 'window-main')).toEqual({
			order: [RUN_A.id, GIT.id],
			activeId: RUN_A.id,
			mru: [RUN_A.id, GIT.id],
		});
		expect(harness.snapshot.surfaces[MAIN_CHAT]).toBeUndefined();
		expect(harness.transfers).toEqual([]);
		expect(harness.present).toHaveBeenCalledExactlyOnceWith(RUN_A.id);
	});

	test('adds an unopened run to a window without a conversation', async () => {
		const harness = createPlacementHarness({ initial: layoutWith() });
		const service = new WorkspaceRunPlacementService(harness.deps);

		await expect(service.showInWindow('run-a', 'window-files')).resolves.toBe(RUN_A.id);

		expect(windowTabs(harness.snapshot, 'window-files')).toEqual({
			order: [CANONICAL_FILES_SURFACE_ID, RUN_A.id],
			activeId: RUN_A.id,
			mru: [RUN_A.id, CANONICAL_FILES_SURFACE_ID],
		});
		expect(findWorkspaceChatPlacement(harness.snapshot, 'chat-a')?.windowId).toBe('window-main');
	});

	test.each([true, false])(
		'focuses a run already shown in another window without moving it (run tab active: %s)',
		async (runActive) => {
			const harness = createPlacementHarness({ initial: runPlacedInFilesWindow(runActive) });
			const service = new WorkspaceRunPlacementService(harness.deps);

			await expect(service.showInWindow('run-a', 'window-main')).resolves.toBe(RUN_A.id);

			expect(windowTabs(harness.snapshot, 'window-files').activeId).toBe(RUN_A.id);
			expect(windowTabs(harness.snapshot, 'window-main').order).toEqual([MAIN_CHAT]);
			expect(harness.transfers).toEqual([]);
			expect(harness.present).toHaveBeenCalledExactlyOnceWith(RUN_A.id);
		},
	);

	test('focuses a run dropped back onto the window that already shows it', async () => {
		const initial = runPlacedInFilesWindow(false);
		const harness = createPlacementHarness({ initial });
		const service = new WorkspaceRunPlacementService(harness.deps);

		await expect(service.swapIntoWindow('run-a', 'window-files', CHAT_A)).resolves.toBe(RUN_A.id);

		expect(windowTabs(harness.snapshot, 'window-files').activeId).toBe(RUN_A.id);
		expect(harness.snapshot.surfaces).toEqual(initial.surfaces);
		expect(harness.transfers).toEqual([]);
	});

	test('swaps a run with the Chat active in the dropped-on window', async () => {
		const harness = createPlacementHarness({ initial: runPlacedInFilesWindow(true) });
		const service = new WorkspaceRunPlacementService(harness.deps);

		await expect(service.swapIntoWindow('run-a', 'window-main', CHAT_A)).resolves.toBe(RUN_A.id);

		expect(windowTabs(harness.snapshot, 'window-main')).toEqual({
			order: [RUN_A.id],
			activeId: RUN_A.id,
			mru: [RUN_A.id],
		});
		expect(windowTabs(harness.snapshot, 'window-files')).toEqual({
			order: [CANONICAL_FILES_SURFACE_ID, FILES_CHAT],
			activeId: FILES_CHAT,
			mru: [FILES_CHAT, CANONICAL_FILES_SURFACE_ID],
		});
		expect(harness.snapshot.surfaces[FILES_CHAT]).toEqual({
			id: FILES_CHAT,
			type: 'chat',
			chatId: 'chat-a',
		});
		expect(harness.transfers).toEqual([
			{ sourceSurfaceId: MAIN_CHAT, destinationSurfaceId: FILES_CHAT, chatId: 'chat-a' },
		]);
		expect(harness.present).toHaveBeenCalledExactlyOnceWith(RUN_A.id);
	});

	test('swaps two runs without transferring a Chat surface', async () => {
		const harness = createPlacementHarness({
			initial: layoutWith(
				{ type: 'register-surface', surface: RUN_B, windowId: 'window-main' },
				{ type: 'register-surface', surface: RUN_A, windowId: 'window-files' },
				{ type: 'activate-window-tab', windowId: 'window-files', surfaceId: RUN_A.id },
			),
		});
		const service = new WorkspaceRunPlacementService(harness.deps);

		await expect(service.swapIntoWindow('run-a', 'window-main', RUN_B_ID)).resolves.toBe(RUN_A.id);

		expect(windowTabs(harness.snapshot, 'window-main')).toEqual({
			order: [RUN_A.id],
			activeId: RUN_A.id,
			mru: [RUN_A.id],
		});
		expect(windowTabs(harness.snapshot, 'window-files')).toEqual({
			order: [CANONICAL_FILES_SURFACE_ID, RUN_B.id],
			activeId: RUN_B.id,
			mru: [RUN_B.id, CANONICAL_FILES_SURFACE_ID],
		});
		expect(
			Object.values(harness.snapshot.surfaces).filter((surface) => surface.type === 'chat'),
		).toEqual([]);
		expect(harness.transfers).toEqual([]);
	});

	test('takes the destination conversation tab position and leaves other tabs in place', async () => {
		const harness = createPlacementHarness({
			initial: layoutWith(
				{ type: 'register-surface', surface: GIT, windowId: 'window-main' },
				{ type: 'register-surface', surface: RUN_A, windowId: 'window-files' },
			),
		});
		const service = new WorkspaceRunPlacementService(harness.deps);

		await expect(service.swapIntoWindow('run-a', 'window-main', CHAT_A)).resolves.toBe(RUN_A.id);

		expect(windowTabs(harness.snapshot, 'window-main')).toEqual({
			order: [RUN_A.id, GIT.id],
			activeId: RUN_A.id,
			mru: [RUN_A.id, GIT.id],
		});
		expect(windowTabs(harness.snapshot, 'window-files')).toEqual({
			order: [CANONICAL_FILES_SURFACE_ID, FILES_CHAT],
			activeId: CANONICAL_FILES_SURFACE_ID,
			mru: [CANONICAL_FILES_SURFACE_ID, FILES_CHAT],
		});
		expect(harness.snapshot.surfaces[FILES_CHAT]).toMatchObject({ chatId: 'chat-a' });
		expect(harness.transfers).toEqual([
			{ sourceSurfaceId: MAIN_CHAT, destinationSurfaceId: FILES_CHAT, chatId: 'chat-a' },
		]);
	});

	test('focuses the run instead of swapping with a conversation other than the previewed one', async () => {
		const harness = createPlacementHarness({ initial: runPlacedInFilesWindow(true) });
		const service = new WorkspaceRunPlacementService(harness.deps);

		await expect(service.swapIntoWindow('run-a', 'window-main', RUN_B_ID)).resolves.toBe(RUN_A.id);

		expect(windowTabs(harness.snapshot, 'window-files').activeId).toBe(RUN_A.id);
		expect(windowTabs(harness.snapshot, 'window-main').order).toEqual([MAIN_CHAT]);
		expect(harness.transfers).toEqual([]);
	});

	test('swaps into the fullscreen window without leaving fullscreen', async () => {
		const harness = createPlacementHarness({ initial: runPlacedInFilesWindow(true) });
		harness.publish([{ type: 'set-fullscreen-window', windowId: 'window-main' }]);
		const service = new WorkspaceRunPlacementService(harness.deps);

		await expect(service.swapIntoWindow('run-a', 'window-main', CHAT_A)).resolves.toBe(RUN_A.id);

		expect(harness.snapshot.fullscreenWindowId).toBe('window-main');
		expect(windowTabs(harness.snapshot, 'window-main').activeId).toBe(RUN_A.id);
	});

	test('does not swap with a window hidden by fullscreen', async () => {
		const initial = reduceWorkspaceLayout(runPlacedInFilesWindow(true), [
			{ type: 'set-fullscreen-window', windowId: 'window-files' },
		]);
		const harness = createPlacementHarness({ initial });
		const service = new WorkspaceRunPlacementService(harness.deps);

		await expect(service.swapIntoWindow('run-a', 'window-main', CHAT_A)).resolves.toBe(RUN_A.id);

		expect(harness.snapshot.surfaces).toEqual(initial.surfaces);
		expect(windowTabs(harness.snapshot, 'window-main').order).toEqual([MAIN_CHAT]);
		expect(harness.transfers).toEqual([]);
	});

	test('focuses the run without a transfer while the destination window is reserved', async () => {
		const harness = createPlacementHarness({ initial: runPlacedInFilesWindow(true) });
		harness.deps.windowReservations.add('window-main');
		const service = new WorkspaceRunPlacementService(harness.deps);

		await expect(service.swapIntoWindow('run-a', 'window-main', CHAT_A)).resolves.toBe(RUN_A.id);

		expect(windowTabs(harness.snapshot, 'window-main').order).toEqual([MAIN_CHAT]);
		expect(windowTabs(harness.snapshot, 'window-files').activeId).toBe(RUN_A.id);
		expect(harness.transfers).toEqual([]);
	});

	test('does not swap with a conversation whose surface is reserved', async () => {
		const initial = runPlacedInFilesWindow(true);
		const harness = createPlacementHarness({ initial });
		harness.deps.surfaceReservations.add(MAIN_CHAT);
		const service = new WorkspaceRunPlacementService(harness.deps);

		await expect(service.swapIntoWindow('run-a', 'window-main', CHAT_A)).resolves.toBe(RUN_A.id);

		expect(harness.snapshot.surfaces).toEqual(initial.surfaces);
		expect(windowTabs(harness.snapshot, 'window-files').activeId).toBe(RUN_A.id);
		expect(harness.transfers).toEqual([]);
	});

	test.each(['window', 'surface'] as const)(
		'rejects focusing a run while its %s is reserved',
		async (reserved) => {
			const initial = runPlacedInFilesWindow(true);
			const harness = createPlacementHarness({ initial });
			if (reserved === 'window') harness.deps.windowReservations.add('window-files');
			else harness.deps.surfaceReservations.add(RUN_A.id);
			const service = new WorkspaceRunPlacementService(harness.deps);

			await expect(service.showInWindow('run-a', 'window-main')).rejects.toThrow(
				'Failed to open view',
			);

			expect(harness.snapshot).toBe(initial);
			expect(harness.present).not.toHaveBeenCalled();
		},
	);

	test('rolls back the displaced Chat transfer when the swap cannot publish', async () => {
		const initial = runPlacedInFilesWindow(true);
		const harness = createPlacementHarness({ initial, failPublication: true });
		const service = new WorkspaceRunPlacementService(harness.deps);
		const publication = { publish: vi.fn(), rollback: vi.fn() };
		harness.deps.prepareChatSurfaceTransfer.mockReturnValue(publication);

		await expect(service.swapIntoWindow('run-a', 'window-main', CHAT_A)).rejects.toThrow(
			'Layout publication failed',
		);

		expect(publication.publish).toHaveBeenCalledOnce();
		expect(publication.rollback).toHaveBeenCalledOnce();
		expect(harness.snapshot).toBe(initial);
	});

	test('rejects a drop whose window closed instead of opening the run elsewhere', async () => {
		const initial = layoutWith();
		const harness = createPlacementHarness({ initial });
		const service = new WorkspaceRunPlacementService(harness.deps);

		await expect(
			service.showInWindow('run-a', 'window-closed' as WorkspaceWindowId),
		).rejects.toThrow('Failed to open view');

		expect(harness.snapshot).toBe(initial);
	});

	test('rejects a reserved drop window for an unopened run', async () => {
		const initial = layoutWith();
		const harness = createPlacementHarness({ initial });
		harness.deps.windowReservations.add('window-files');
		const service = new WorkspaceRunPlacementService(harness.deps);

		await expect(service.showInWindow('run-a', 'window-files')).rejects.toThrow(
			'Failed to open view',
		);

		expect(harness.snapshot).toBe(initial);
	});

	test('moves a mobile-only run into the dropped-on window exactly once', async () => {
		const harness = createPlacementHarness({
			initial: layoutWith({ type: 'register-surface', surface: RUN_A }),
		});
		const service = new WorkspaceRunPlacementService(harness.deps);

		await expect(service.showInWindow('run-a', 'window-main')).resolves.toBe(RUN_A.id);

		expect(windowTabs(harness.snapshot, 'window-main').order).toEqual([RUN_A.id]);
		expect(windowTabs(harness.snapshot, 'window-main').activeId).toBe(RUN_A.id);
		expect(harness.snapshot.mobileOnlySurfaceIds).toEqual([]);
		expect(windowIdOfSurface(harness.snapshot.desktopRoot, RUN_A.id)).toBe('window-main');
	});

	test('shows the run on the mobile screen without swapping or adding a window', async () => {
		const initial = runPlacedInFilesWindow(false);
		const harness = createPlacementHarness({ initial, mobile: true });
		const service = new WorkspaceRunPlacementService(harness.deps);

		await expect(service.swapIntoWindow('run-a', 'window-main', CHAT_A)).resolves.toBe(RUN_A.id);

		expect(harness.snapshot.mobileActiveSurfaceId).toBe(RUN_A.id);
		expect(harness.snapshot.desktopRoot).toBe(initial.desktopRoot);
		expect(harness.snapshot.surfaces).toBe(initial.surfaces);
		expect(harness.transfers).toEqual([]);
	});
});

describe('sidebar run drop on a window edge', () => {
	function splitReady(initial: WorkspaceLayoutSnapshot) {
		const harness = createPlacementHarness({ initial });
		harness.deps.resolveSplitAdmission = allowWorkspaceSplit;
		return harness;
	}

	test('opens an unopened run in a new window beside the dropped-on window', async () => {
		const harness = splitReady(layoutWith());
		const service = new WorkspaceRunPlacementService(harness.deps);

		await expect(service.openInNewWindow('run-a', 'window-main', 'bottom')).resolves.toMatch(
			/^window-/,
		);

		const windowId = windowIdOfSurface(harness.snapshot.desktopRoot, RUN_A.id)!;
		expect(windowId).not.toBe('window-main');
		expect(windowTabs(harness.snapshot, windowId)).toEqual({
			order: [RUN_A.id],
			activeId: RUN_A.id,
			mru: [RUN_A.id],
		});
		expect(windowTabs(harness.snapshot, 'window-main').order).toEqual([MAIN_CHAT]);
		expect(harness.snapshot.desktopRoot).toMatchObject({
			type: 'partition',
			direction: 'horizontal',
			children: [
				{
					type: 'partition',
					direction: 'vertical',
					children: [
						{ type: 'window', id: 'window-main' },
						{ type: 'window', id: windowId },
					],
				},
				{ type: 'window', id: 'window-files' },
			],
		});
		expect(harness.snapshot.mobileOnlySurfaceIds).toEqual([]);
		expect(harness.present).toHaveBeenCalledExactlyOnceWith(RUN_A.id);
	});

	test('opens a new window for a mobile-only run while keeping its surface identity', async () => {
		const harness = splitReady(layoutWith({ type: 'register-surface', surface: RUN_A }));
		const service = new WorkspaceRunPlacementService(harness.deps);

		await expect(service.openInNewWindow('run-a', 'window-main', 'right')).resolves.toMatch(
			/^window-/,
		);

		expect(windowTabs(harness.snapshot, 'window-files').order).toEqual([
			CANONICAL_FILES_SURFACE_ID,
		]);
		expect(windowIdOfSurface(harness.snapshot.desktopRoot, RUN_A.id)).not.toBe('window-main');
		expect(harness.snapshot.mobileOnlySurfaceIds).toEqual([]);
		expect(windowTabs(harness.snapshot, 'window-main').order).toEqual([MAIN_CHAT]);
		expect(
			Object.values(harness.snapshot.surfaces).filter((surface) => surface.type === 'workflow-run'),
		).toEqual([RUN_A]);
	});

	test('leaves fullscreen when opening the new window', async () => {
		const initial = reduceWorkspaceLayout(layoutWith(), [
			{ type: 'set-fullscreen-window', windowId: 'window-files' },
		]);
		const harness = splitReady(initial);
		const service = new WorkspaceRunPlacementService(harness.deps);

		await service.openInNewWindow('run-a', 'window-files', 'left');

		expect(harness.snapshot.fullscreenWindowId).toBeNull();
	});

	test('focuses a run already shown in a window instead of opening another', async () => {
		const initial = runPlacedInFilesWindow(false);
		const harness = splitReady(initial);
		const service = new WorkspaceRunPlacementService(harness.deps);

		await expect(service.openInNewWindow('run-a', 'window-main', 'right')).resolves.toBe(
			'window-files',
		);

		expect(collectWindowNodes(harness.snapshot.desktopRoot)).toHaveLength(2);
		expect(windowTabs(harness.snapshot, 'window-files').activeId).toBe(RUN_A.id);
	});

	test('reports a blocked split without changing the layout', async () => {
		const initial = layoutWith();
		const harness = createPlacementHarness({ initial });
		harness.deps.resolveSplitAdmission = () => ({ allowed: false, reason: 'too-small' });
		const service = new WorkspaceRunPlacementService(harness.deps);

		await expect(service.openInNewWindow('run-a', 'window-main', 'left')).rejects.toBeInstanceOf(
			WorkspaceSplitBlockedError,
		);

		expect(harness.snapshot).toBe(initial);
		expect(harness.present).not.toHaveBeenCalled();
	});

	test.each(['closed', 'reserved'] as const)(
		'rejects an explicit drop on a %s window without retargeting another window',
		async (state) => {
			const initial = layoutWith();
			const harness = splitReady(initial);
			const target = (state === 'closed' ? 'window-gone' : 'window-files') as WorkspaceWindowId;
			if (state === 'reserved') harness.deps.windowReservations.add(target);
			const service = new WorkspaceRunPlacementService(harness.deps);

			await expect(service.openInNewWindow('run-a', target, 'right')).rejects.toThrow(
				'Failed to open view',
			);

			expect(harness.snapshot).toBe(initial);
		},
	);

	test('falls back to the last focused window only when no drop target is given', async () => {
		const harness = splitReady(layoutWith());
		const service = new WorkspaceRunPlacementService(harness.deps);

		await expect(service.openInNewWindow('run-a')).resolves.toMatch(/^window-/);

		expect(windowIdOfSurface(harness.snapshot.desktopRoot, RUN_A.id)).not.toBeNull();
	});

	test('shows the run on the mobile screen without adding a desktop window', async () => {
		const initial = layoutWith();
		const harness = createPlacementHarness({ initial, mobile: true });
		const service = new WorkspaceRunPlacementService(harness.deps);

		await expect(service.openInNewWindow('run-a', 'window-main', 'right')).resolves.toBe(
			'window-main',
		);

		expect(harness.snapshot.mobileActiveSurfaceId).toBe(RUN_A.id);
		expect(harness.snapshot.desktopRoot).toBe(initial.desktopRoot);
	});
});
