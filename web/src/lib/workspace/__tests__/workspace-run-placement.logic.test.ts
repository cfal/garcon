import { createPlacementContext } from '../placement/placement-context.js';
import { describe, expect, test, vi } from 'vitest';
import {
	CANONICAL_CHAT_SURFACE_ID,
	CANONICAL_FILES_SURFACE_ID,
	canonicalWorkspaceSnapshot,
} from '../canonical-layout';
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
	ConversationPlacementService,
	findWorkspaceChatPlacement,
} from '../placement/conversation-placement';
import { collectWindowNodes, windowIdOfSurface } from '../window-tree';
import { WorkspaceSplitBlockedError } from '../workspace-split-blocked-error';
import { createPlacementHarness, type PlacementHarnessOptions } from './placement-test-harness';
import { allowWorkspaceSplit } from './workspace-geometry-test-fixtures';

const RUN_A = workflowRunSurface('run-a');
const RUN_A_CONTENT = { kind: 'run', runId: RUN_A.runId } as const;
const RUN_B = workflowRunSurface('run-b');
const GIT = portableSingletonDescriptor('git');
const MAIN_CHAT = CANONICAL_CHAT_SURFACE_ID;
const FILES_CHAT = chatViewSurfaceId('window-files');

function runPlacement(options: PlacementHarnessOptions) {
	const harness = createPlacementHarness(options);
	return { harness, service: new ConversationPlacementService(harness.deps) };
}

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

describe('openRelated', () => {
	test('replaces the presented source Chat with an unopened run in the same tab slot', async () => {
		const initial = layoutWith({ type: 'register-surface', surface: GIT, windowId: 'window-main' });
		const harness = createPlacementHarness({ initial });
		const service = new ConversationPlacementService(harness.deps);

		await expect(
			service.openRelated({ ...owningSource, target: RUN_A_CONTENT, swap: true }),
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
			const service = new ConversationPlacementService(harness.deps);

			await expect(
				service.openRelated({ ...owningSource, target: RUN_A_CONTENT, swap: false }),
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
			const service = new ConversationPlacementService(harness.deps);

			await expect(
				service.openRelated({ ...owningSource, target: RUN_A_CONTENT, swap: true }),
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
		const service = new ConversationPlacementService(harness.deps);

		await expect(
			service.openRelated({ ...owningSource, target: RUN_A_CONTENT, swap: true }),
		).resolves.toBe(RUN_A.id);
		expect(findWorkspaceChatPlacement(harness.snapshot, 'chat-a')?.windowId).toBe('window-main');
		expect(windowTabs(harness.snapshot, 'window-files').order).toEqual([
			CANONICAL_FILES_SURFACE_ID,
			RUN_A.id,
		]);
		expect(harness.transfers).toEqual([]);
		expect(harness.present).toHaveBeenCalledExactlyOnceWith(RUN_A.id);
	});

	test('leaves the layout untouched while the source conversation is reserved', async () => {
		const initial = layoutWith();
		const harness = createPlacementHarness({ initial });
		harness.deps.surfaceReservations.add(MAIN_CHAT);
		const service = new ConversationPlacementService(harness.deps);

		await expect(
			service.openRelated({ ...owningSource, target: RUN_A_CONTENT, swap: true }),
		).resolves.toBe(RUN_A.id);
		expect(harness.snapshot).toBe(initial);
		expect(harness.present).not.toHaveBeenCalled();
	});

	test('replaces the mobile screen without duplicating the run or touching the desktop layout', async () => {
		const harness = createPlacementHarness({ initial: layoutWith(), mobile: true });
		const service = new ConversationPlacementService(harness.deps);
		const request = { ...owningSource, mobile: true, target: RUN_A_CONTENT, swap: true };

		await expect(service.openRelated(request)).resolves.toBe(RUN_A.id);
		expect(harness.snapshot.mobileActiveSurfaceId).toBe(RUN_A.id);
		await expect(service.openRelated(request)).resolves.toBeNull();

		harness.publish([{ type: 'set-mobile-presentation', activeId: MAIN_CHAT, returnStack: [] }]);
		await expect(service.openRelated(request)).resolves.toBe(RUN_A.id);
		expect(harness.snapshot.mobileActiveSurfaceId).toBe(RUN_A.id);
		expect(harness.snapshot.mobileOnlySurfaceIds).toEqual([RUN_A.id]);
		expect(findWorkspaceChatPlacement(harness.snapshot, 'chat-a')?.windowId).toBe('window-main');
		expect(harness.transfers).toEqual([]);
	});

	test('does not duplicate a run already placed on the desktop when shown on mobile', async () => {
		const harness = createPlacementHarness({ initial: runPlacedInFilesWindow(true), mobile: true });
		const service = new ConversationPlacementService(harness.deps);

		await expect(
			service.openRelated({ ...owningSource, mobile: true, target: RUN_A_CONTENT, swap: true }),
		).resolves.toBe(RUN_A.id);
		expect(harness.snapshot.mobileActiveSurfaceId).toBe(RUN_A.id);
		expect(harness.snapshot.mobileOnlySurfaceIds).toEqual([]);
	});

	test('rejects without moving anything when publication fails', async () => {
		const initial = runPlacedInFilesWindow(true);
		const harness = createPlacementHarness({ initial, failPublication: true });
		const service = new ConversationPlacementService(harness.deps);

		await expect(
			service.openRelated({ ...owningSource, target: RUN_A_CONTENT, swap: true }),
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
		const service = new ConversationPlacementService(harness.deps);

		await expect(
			service.openRelated({ ...owningSource, target: RUN_A_CONTENT, swap: true }),
		).resolves.toBeNull();
		expect(harness.snapshot).toBe(initial);
		expect(harness.transfers).toEqual([]);
	});

	test.each([
		{ name: 'the request is no longer current', stale: { isCurrent: () => false } },
		{
			name: 'another tab became active in the source window',
			stale: { inactive: inactiveSource },
		},
	])('resolves null without swapping an already placed run when $name', async ({ stale }) => {
		const initial = reduceWorkspaceLayout(runPlacedInFilesWindow(true), stale.inactive ?? []);
		const { harness, service } = runPlacement({ initial });

		await expect(
			service.openRelated({
				...owningSource,
				target: RUN_A_CONTENT,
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
			new ConversationPlacementService(switchedMode.deps).openRelated({
				...owningSource,
				target: RUN_A_CONTENT,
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
			new ConversationPlacementService(otherScreen.deps).openRelated({
				...owningSource,
				mobile: true,
				target: RUN_A_CONTENT,
				swap: true,
			}),
		).resolves.toBeNull();
		expect(otherScreen.snapshot.mobileActiveSurfaceId).toBe(CANONICAL_FILES_SURFACE_ID);
	});
});

describe('openRun', () => {
	test('focuses a run placed in another window instead of moving it', async () => {
		const harness = createPlacementHarness({ initial: runPlacedInFilesWindow(false) });
		const service = new ConversationPlacementService(harness.deps);

		await service.openRun(RUN_A, 'window-main');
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
		const service = new ConversationPlacementService(harness.deps);

		await service.openRun(RUN_A, 'window-main');
		expect(windowTabs(harness.snapshot, 'window-main')).toEqual({
			order: [RUN_A.id, GIT.id],
			activeId: RUN_A.id,
			mru: [RUN_A.id, GIT.id],
		});

		harness.publish([{ type: 'activate-window-tab', windowId: 'window-main', surfaceId: GIT.id }]);
		harness.deps.windowReservations.add('window-main');
		await service.openRun(RUN_A, 'window-files');
		expect(windowTabs(harness.snapshot, 'window-main').activeId).toBe(GIT.id);
	});

	test('replaces the run shown in the target window', async () => {
		const initial = reduceWorkspaceLayout(canonicalWorkspaceSnapshot(), [
			{ type: 'register-surface', surface: RUN_A, windowId: 'window-main' },
		]);
		const harness = createPlacementHarness({ initial });
		const service = new ConversationPlacementService(harness.deps);

		await service.openRun(RUN_B, 'window-main');
		expect(windowTabs(harness.snapshot, 'window-main').order).toEqual([RUN_B.id]);
		expect(harness.snapshot.surfaces[RUN_A.id]).toBeUndefined();
	});

	test('moves a mobile-only run into the target window, replacing its conversation', async () => {
		const initial = layoutWith({ type: 'register-surface', surface: RUN_A });
		expect(initial.mobileOnlySurfaceIds).toEqual([RUN_A.id]);
		const harness = createPlacementHarness({ initial });
		const service = new ConversationPlacementService(harness.deps);

		await service.openRun(RUN_A, 'window-main');
		expect(windowTabs(harness.snapshot, 'window-main').order).toEqual([RUN_A.id]);
		expect(windowTabs(harness.snapshot, 'window-main').activeId).toBe(RUN_A.id);
		expect(harness.snapshot.mobileOnlySurfaceIds).toEqual([]);
	});

	test('leaves the layout untouched while the target conversation is reserved', async () => {
		const initial = layoutWith();
		const harness = createPlacementHarness({ initial });
		harness.deps.surfaceReservations.add(MAIN_CHAT);
		const service = new ConversationPlacementService(harness.deps);

		await service.openRun(RUN_B, 'window-main');
		expect(harness.snapshot).toBe(initial);
		expect(harness.present).not.toHaveBeenCalled();
	});
});

const CHAT_A = { kind: 'chat', chatId: 'chat-a' } as const;
const RUN_B_CONTENT = { kind: 'run', runId: 'run-b' } as const;

describe('sidebar run drop in a window', () => {
	test('replaces the Chat shown in the dropped-on window with an unopened run', async () => {
		const initial = layoutWith({ type: 'register-surface', surface: GIT, windowId: 'window-main' });
		const { harness, service } = runPlacement({ initial });

		await expect(service.showInWindow(RUN_A_CONTENT, 'window-main')).resolves.toBe(RUN_A.id);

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
		const { harness, service } = runPlacement({ initial: layoutWith() });

		await expect(service.showInWindow(RUN_A_CONTENT, 'window-files')).resolves.toBe(RUN_A.id);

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
			const { harness, service } = runPlacement({ initial: runPlacedInFilesWindow(runActive) });

			await expect(service.showInWindow(RUN_A_CONTENT, 'window-main')).resolves.toBe(RUN_A.id);

			expect(windowTabs(harness.snapshot, 'window-files').activeId).toBe(RUN_A.id);
			expect(windowTabs(harness.snapshot, 'window-main').order).toEqual([MAIN_CHAT]);
			expect(harness.transfers).toEqual([]);
			expect(harness.present).toHaveBeenCalledExactlyOnceWith(RUN_A.id);
		},
	);

	test('focuses a run dropped back onto the window that already shows it', async () => {
		const initial = runPlacedInFilesWindow(false);
		const { harness, service } = runPlacement({ initial });

		await expect(service.swapIntoWindow(RUN_A_CONTENT, 'window-files', CHAT_A)).resolves.toBe(RUN_A.id);

		expect(windowTabs(harness.snapshot, 'window-files').activeId).toBe(RUN_A.id);
		expect(harness.snapshot.surfaces).toEqual(initial.surfaces);
		expect(harness.transfers).toEqual([]);
	});

	test('swaps a run with the Chat active in the dropped-on window', async () => {
		const { harness, service } = runPlacement({ initial: runPlacedInFilesWindow(true) });

		await expect(service.swapIntoWindow(RUN_A_CONTENT, 'window-main', CHAT_A)).resolves.toBe(RUN_A.id);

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
		const { harness, service } = runPlacement({
			initial: layoutWith(
				{ type: 'register-surface', surface: RUN_B, windowId: 'window-main' },
				{ type: 'register-surface', surface: RUN_A, windowId: 'window-files' },
				{ type: 'activate-window-tab', windowId: 'window-files', surfaceId: RUN_A.id },
			),
		});

		await expect(service.swapIntoWindow(RUN_A_CONTENT, 'window-main', RUN_B_CONTENT)).resolves.toBe(
			RUN_A.id,
		);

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
		const { harness, service } = runPlacement({
			initial: layoutWith(
				{ type: 'register-surface', surface: GIT, windowId: 'window-main' },
				{ type: 'register-surface', surface: RUN_A, windowId: 'window-files' },
			),
		});

		await expect(service.swapIntoWindow(RUN_A_CONTENT, 'window-main', CHAT_A)).resolves.toBe(RUN_A.id);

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
		const { harness, service } = runPlacement({ initial: runPlacedInFilesWindow(true) });

		await expect(service.swapIntoWindow(RUN_A_CONTENT, 'window-main', RUN_B_CONTENT)).resolves.toBe(
			RUN_A.id,
		);

		expect(windowTabs(harness.snapshot, 'window-files').activeId).toBe(RUN_A.id);
		expect(windowTabs(harness.snapshot, 'window-main').order).toEqual([MAIN_CHAT]);
		expect(harness.transfers).toEqual([]);
	});

	test('swaps into the fullscreen window without leaving fullscreen', async () => {
		const { harness, service } = runPlacement({ initial: runPlacedInFilesWindow(true) });
		harness.publish([{ type: 'set-fullscreen-window', windowId: 'window-main' }]);

		await expect(service.swapIntoWindow(RUN_A_CONTENT, 'window-main', CHAT_A)).resolves.toBe(RUN_A.id);

		expect(harness.snapshot.fullscreenWindowId).toBe('window-main');
		expect(windowTabs(harness.snapshot, 'window-main').activeId).toBe(RUN_A.id);
	});

	test('does not swap with a window hidden by fullscreen', async () => {
		const initial = reduceWorkspaceLayout(runPlacedInFilesWindow(true), [
			{ type: 'set-fullscreen-window', windowId: 'window-files' },
		]);
		const { harness, service } = runPlacement({ initial });

		await expect(service.swapIntoWindow(RUN_A_CONTENT, 'window-main', CHAT_A)).resolves.toBe(RUN_A.id);

		expect(harness.snapshot.surfaces).toEqual(initial.surfaces);
		expect(windowTabs(harness.snapshot, 'window-main').order).toEqual([MAIN_CHAT]);
		expect(harness.transfers).toEqual([]);
	});

	test.each(['window', 'surface'] as const)(
		'focuses the run without swapping while the destination %s is reserved',
		async (reserved) => {
			const initial = runPlacedInFilesWindow(true);
			const { harness, service } = runPlacement({ initial });
			if (reserved === 'window') harness.deps.windowReservations.add('window-main');
			else harness.deps.surfaceReservations.add(MAIN_CHAT);

			await expect(service.swapIntoWindow(RUN_A_CONTENT, 'window-main', CHAT_A)).resolves.toBe(RUN_A.id);

			expect(harness.snapshot.surfaces).toEqual(initial.surfaces);
			expect(windowTabs(harness.snapshot, 'window-main').order).toEqual([MAIN_CHAT]);
			expect(windowTabs(harness.snapshot, 'window-files').activeId).toBe(RUN_A.id);
			expect(harness.transfers).toEqual([]);
		},
	);

	test.each(['window', 'surface'] as const)(
		'rejects focusing a run while its %s is reserved',
		async (reserved) => {
			const initial = runPlacedInFilesWindow(true);
			const { harness, service } = runPlacement({ initial });
			if (reserved === 'window') harness.deps.windowReservations.add('window-files');
			else harness.deps.surfaceReservations.add(RUN_A.id);

			await expect(service.showInWindow(RUN_A_CONTENT, 'window-main')).rejects.toThrow(
				'Failed to open view',
			);

			expect(harness.snapshot).toBe(initial);
			expect(harness.present).not.toHaveBeenCalled();
		},
	);

	test('rolls back the displaced Chat transfer when the swap cannot publish', async () => {
		const initial = runPlacedInFilesWindow(true);
		const { harness, service } = runPlacement({ initial, failPublication: true });
		const publication = { publish: vi.fn(), rollback: vi.fn() };
		harness.deps.prepareChatSurfaceTransfer.mockReturnValue(publication);

		await expect(service.swapIntoWindow(RUN_A_CONTENT, 'window-main', CHAT_A)).rejects.toThrow(
			'Layout publication failed',
		);

		expect(publication.publish).toHaveBeenCalledOnce();
		expect(publication.rollback).toHaveBeenCalledOnce();
		expect(harness.snapshot).toBe(initial);
	});

	test.each(['closed', 'reserved'] as const)(
		'rejects an unopened run dropped on a %s window without retargeting',
		async (status) => {
			const initial = layoutWith();
			const { harness, service } = runPlacement({ initial });
			const target = status === 'closed' ? 'window-closed' : 'window-files';
			if (status === 'reserved') harness.deps.windowReservations.add(target);

			await expect(service.showInWindow(RUN_A_CONTENT, target)).rejects.toThrow('Failed to open view');
			expect(harness.snapshot).toBe(initial);
		},
	);

	test('moves a mobile-only run into the dropped-on window exactly once', async () => {
		const { harness, service } = runPlacement({
			initial: layoutWith({ type: 'register-surface', surface: RUN_A }),
		});

		await expect(service.showInWindow(RUN_A_CONTENT, 'window-main')).resolves.toBe(RUN_A.id);

		expect(windowTabs(harness.snapshot, 'window-main').order).toEqual([RUN_A.id]);
		expect(windowTabs(harness.snapshot, 'window-main').activeId).toBe(RUN_A.id);
		expect(harness.snapshot.mobileOnlySurfaceIds).toEqual([]);
		expect(windowIdOfSurface(harness.snapshot.desktopRoot, RUN_A.id)).toBe('window-main');
	});

	test('shows the run on the mobile screen without swapping or adding a window', async () => {
		const initial = runPlacedInFilesWindow(false);
		const { harness, service } = runPlacement({ initial, mobile: true });

		await expect(service.swapIntoWindow(RUN_A_CONTENT, 'window-main', CHAT_A)).resolves.toBe(RUN_A.id);

		expect(harness.snapshot.mobileActiveSurfaceId).toBe(RUN_A.id);
		expect(harness.snapshot.desktopRoot).toBe(initial.desktopRoot);
		expect(harness.snapshot.surfaces).toBe(initial.surfaces);
		expect(harness.transfers).toEqual([]);
	});
});

describe('sidebar run drop on a window edge', () => {
	function splitReady(initial: WorkspaceLayoutSnapshot) {
		return runPlacement({ initial, resolveSplitAdmission: allowWorkspaceSplit });
	}

	test('opens an unopened run in a new window beside the dropped-on window', async () => {
		const { harness, service } = splitReady(layoutWith());

		await expect(service.openInNewWindow(RUN_A_CONTENT, 'window-main', 'bottom')).resolves.toMatch(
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
		const { harness, service } = splitReady(
			layoutWith({ type: 'register-surface', surface: RUN_A }),
		);

		await expect(service.openInNewWindow(RUN_A_CONTENT, 'window-main', 'right')).resolves.toMatch(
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
		const { harness, service } = splitReady(initial);

		await service.openInNewWindow(RUN_A_CONTENT, 'window-files', 'left');

		expect(harness.snapshot.fullscreenWindowId).toBeNull();
	});

	test('focuses a run already shown in a window instead of opening another', async () => {
		const initial = runPlacedInFilesWindow(false);
		const { harness, service } = splitReady(initial);

		await expect(service.openInNewWindow(RUN_A_CONTENT, 'window-main', 'right')).resolves.toBe(
			'window-files',
		);

		expect(collectWindowNodes(harness.snapshot.desktopRoot)).toHaveLength(2);
		expect(windowTabs(harness.snapshot, 'window-files').activeId).toBe(RUN_A.id);
	});

	test('reports a blocked split without changing the layout', async () => {
		const initial = layoutWith();
		const { harness, service } = runPlacement({
			initial,
			resolveSplitAdmission: () => ({ allowed: false, reason: 'too-small' }),
		});

		await expect(service.openInNewWindow(RUN_A_CONTENT, 'window-main', 'left')).rejects.toBeInstanceOf(
			WorkspaceSplitBlockedError,
		);

		expect(harness.snapshot).toBe(initial);
		expect(harness.present).not.toHaveBeenCalled();
	});

	test.each(['closed', 'reserved'] as const)(
		'rejects an explicit drop on a %s window without retargeting another window',
		async (state) => {
			const initial = layoutWith();
			const { harness, service } = splitReady(initial);
			const target = state === 'closed' ? 'window-gone' : 'window-files';
			if (state === 'reserved') harness.deps.windowReservations.add(target);

			await expect(service.openInNewWindow(RUN_A_CONTENT, target, 'right')).rejects.toThrow(
				'Failed to open view',
			);

			expect(harness.snapshot).toBe(initial);
		},
	);

	test('falls back to the last focused window only when no drop target is given', async () => {
		const { harness, service } = splitReady(layoutWith());

		await expect(service.openInNewWindow(RUN_A_CONTENT)).resolves.toMatch(/^window-/);

		expect(windowIdOfSurface(harness.snapshot.desktopRoot, RUN_A.id)).not.toBeNull();
	});

	test('shows the run on the mobile screen without adding a desktop window', async () => {
		const initial = layoutWith();
		const { harness, service } = runPlacement({ initial, mobile: true });

		await expect(service.openInNewWindow(RUN_A_CONTENT, 'window-main', 'right')).resolves.toBe(
			'window-main',
		);

		expect(harness.snapshot.mobileActiveSurfaceId).toBe(RUN_A.id);
		expect(harness.snapshot.desktopRoot).toBe(initial.desktopRoot);
	});
});

describe('conversation policies', () => {
	const child = { kind: 'chat', chatId: 'child' } as const;

	test('a reserved chat slot blocks a chat in a free window', async () => {
		const initial = layoutWith();
		const { harness, service } = runPlacement({ initial });
		harness.deps.surfaceReservations.add(FILES_CHAT);
		await expect(service.showInWindow(child, 'window-files')).rejects.toThrow(
			'Failed to open view',
		);
		expect(harness.snapshot).toBe(initial);
		expect(harness.present).not.toHaveBeenCalled();
	});

	test.each([child, RUN_A_CONTENT])(
		'replacing a reserved run with a $kind checks the correct slot',
		async (target) => {
			const initial = layoutWith({
				type: 'register-surface',
				surface: RUN_B,
				windowId: 'window-files',
			});
			const { harness, service } = runPlacement({ initial });
			harness.deps.surfaceReservations.add(RUN_B.id);
			const pending = service.showInWindow(target, 'window-files');
			if (target.kind === 'run') {
				await expect(pending).rejects.toThrow('Failed to open view');
				expect(harness.snapshot).toBe(initial);
				expect(harness.present).not.toHaveBeenCalled();
			} else {
				await expect(pending).resolves.toBe(FILES_CHAT);
				expect(harness.snapshot.surfaces[RUN_B.id]).toBeUndefined();
				expect(harness.snapshot.surfaces[FILES_CHAT]).toMatchObject({ chatId: child.chatId });
				expect(harness.present).toHaveBeenCalledExactlyOnceWith(FILES_CHAT);
			}
		},
	);

	test.each([child, RUN_A_CONTENT])(
		'only the source window is reserved with an inactive $kind elsewhere',
		async (target) => {
			const initial = layoutWith(
				target.kind === 'chat'
					? { type: 'set-window-chat', windowId: 'window-files', chatId: target.chatId }
					: { type: 'register-surface', surface: RUN_A, windowId: 'window-files' },
				{
					type: 'activate-window-tab',
					windowId: 'window-files',
					surfaceId: CANONICAL_FILES_SURFACE_ID,
				},
			);
			const { harness, service } = runPlacement({ initial });
			harness.deps.windowReservations.add('window-main');
			const id = target.kind === 'chat' ? FILES_CHAT : RUN_A.id;
			await expect(service.openRelated({ ...owningSource, target, swap: true })).resolves.toBe(id);
			expect(windowTabs(harness.snapshot, 'window-files').activeId).toBe(
				target.kind === 'chat' ? FILES_CHAT : CANONICAL_FILES_SURFACE_ID,
			);
			expect(harness.present).toHaveBeenCalledExactlyOnceWith(id);
			expect(harness.transfers).toEqual([]);
		},
	);

	describe.each([true, false])('mobile=%s', (mobile) => {
		test.each([true, false])(
			'reserving the run ID blocks show, split and related placement (registered=%s)',
			async (registered) => {
				const initial = registered
					? layoutWith({ type: 'register-surface', surface: RUN_A })
					: layoutWith();
				const { harness, service } = runPlacement({
					initial,
					mobile,
					resolveSplitAdmission: allowWorkspaceSplit,
				});
				harness.deps.surfaceReservations.add(RUN_A.id);
				await expect(service.showInWindow(RUN_A_CONTENT, 'window-main')).rejects.toThrow(
					'Failed to open view',
				);
				await expect(service.openInNewWindow(RUN_A_CONTENT, 'window-main')).rejects.toThrow(
					'Failed to open view',
				);
				expect(harness.present).not.toHaveBeenCalled();
				await expect(
					service.openRelated({ ...owningSource, mobile, target: RUN_A_CONTENT, swap: true }),
				).resolves.toBe(RUN_A.id);
				expect(harness.snapshot).toBe(initial);
				expect(harness.presentationTargets).toEqual([null, null, mobile ? RUN_A.id : null]);
				if (registered) expect(harness.present).toHaveBeenCalledExactlyOnceWith(RUN_A.id);
				else expect(harness.present).not.toHaveBeenCalled();
			},
		);
	});

	test('a related chat on a phone falls back when the requested window is gone', async () => {
		const harness = createPlacementHarness({ initial: layoutWith(), mobile: true });
		const context = createPlacementContext({
			...harness.deps,
			lastFocusedWindowId: () => 'window-files',
		});
		const service = new ConversationPlacementService({ ...harness.deps, ...context });
		await expect(
			service.openRelated({
				...owningSource,
				windowId: 'window-gone',
				mobile: true,
				target: child,
				swap: true,
			}),
		).resolves.toBe(FILES_CHAT);
		expect(harness.snapshot.mobileActiveSurfaceId).toBe(FILES_CHAT);
		expect(harness.snapshot.surfaces[MAIN_CHAT]).toMatchObject({ chatId: 'chat-a' });
	});

	test.each([child, RUN_A_CONTENT])(
		'a missing split anchor for a $kind follows its own fallback rule',
		async (target) => {
			const initial = layoutWith();
			const harness = createPlacementHarness({
				initial,
				resolveSplitAdmission: allowWorkspaceSplit,
			});
			const context = createPlacementContext({
				...harness.deps,
				lastFocusedWindowId: () => 'window-files',
			});
			const service = new ConversationPlacementService({ ...harness.deps, ...context });
			const split = service.openInNewWindow(target, 'window-gone');
			if (target.kind === 'run') {
				await expect(split).rejects.toThrow('Failed to open view');
				expect(harness.snapshot).toBe(initial);
			} else {
				const id = await split;
				expect(findWorkspaceChatPlacement(harness.snapshot, child.chatId)?.windowId).toBe(id);
				expect(collectWindowNodes(harness.snapshot.desktopRoot).map((node) => node.id)).toEqual([
					'window-main',
					'window-files',
					id,
				]);
				expect(harness.present).toHaveBeenCalledExactlyOnceWith(chatViewSurfaceId(id));
			}
		},
	);
});
