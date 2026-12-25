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
import { WorkspaceTabMovementService } from '../placement/workspace-tab-movement-service';
import { collectWindowNodes } from '../window-tree';
import { createPlacementHarness } from './placement-test-harness';

const RUN_A = workflowRunSurface('run-a');
const RUN_B = workflowRunSurface('run-b');
const FILES_CHAT = chatViewSurfaceId('window-files');

function layoutWith(...mutations: WorkspaceLayoutMutation[]): WorkspaceLayoutSnapshot {
	return reduceWorkspaceLayout(canonicalWorkspaceSnapshot(), [
		{ type: 'set-window-chat', windowId: 'window-main', chatId: 'chat-a' },
		...mutations,
	]);
}

function windowTabs(snapshot: WorkspaceLayoutSnapshot, windowId: WorkspaceWindowId) {
	const workspaceWindow = collectWindowNodes(snapshot.desktopRoot).find(
		(candidate) => candidate.id === windowId,
	);
	if (!workspaceWindow) throw new Error(`Missing test window: ${windowId}`);
	return workspaceWindow.tabs;
}

function movementService(
	harness: ReturnType<typeof createPlacementHarness>,
	cancelPendingWindowPointerInteraction = vi.fn(),
) {
	return new WorkspaceTabMovementService({
		...harness.deps,
		cancelPendingWindowPointerInteraction,
		currentWindowId: () => 'window-main',
	});
}

describe('drag-moving a conversation into another window', () => {
	test('moves a run over an unreserved Chat view and activates it', async () => {
		const harness = createPlacementHarness({
			initial: layoutWith({ type: 'register-surface', surface: RUN_A, windowId: 'window-files' }),
		});

		await movementService(harness).moveToWindow(RUN_A.id, 'window-main');
		expect(windowTabs(harness.snapshot, 'window-main').activeId).toBe(RUN_A.id);
		expect(windowTabs(harness.snapshot, 'window-files').order).toEqual([
			CANONICAL_FILES_SURFACE_ID,
		]);
		expect(harness.present).toHaveBeenCalledWith(RUN_A.id);
	});

	test.each([
		{ name: 'Chat view', slot: CANONICAL_CHAT_SURFACE_ID, mutations: [] },
		{
			name: 'workflow run',
			slot: RUN_B.id,
			mutations: [
				{ type: 'register-surface' as const, surface: RUN_B, windowId: 'window-main' as const },
			],
		},
	])('leaves a reserved $name slot alone until it is released', async ({ slot, mutations }) => {
		const initial = layoutWith(
			{ type: 'register-surface', surface: RUN_A, windowId: 'window-files' },
			...mutations,
		);
		const harness = createPlacementHarness({ initial });
		harness.deps.surfaceReservations.add(slot);

		await movementService(harness).moveToWindow(RUN_A.id, 'window-main');
		expect(harness.snapshot).toBe(initial);

		harness.deps.surfaceReservations.delete(slot);
		await movementService(harness).moveToWindow(RUN_A.id, 'window-main');
		expect(windowTabs(harness.snapshot, 'window-main').activeId).toBe(RUN_A.id);
		expect(harness.snapshot.surfaces[slot]).toBeUndefined();
	});

	test('does not move a Chat view over a reserved run', async () => {
		const initial = reduceWorkspaceLayout(canonicalWorkspaceSnapshot(), [
			{ type: 'register-surface', surface: RUN_B, windowId: 'window-main' },
			{ type: 'set-window-chat', windowId: 'window-files', chatId: 'chat-b' },
		]);
		const harness = createPlacementHarness({ initial });
		harness.deps.surfaceReservations.add(RUN_B.id);

		await movementService(harness).moveToWindow(FILES_CHAT, 'window-main');
		expect(harness.snapshot).toBe(initial);
		expect(harness.transfers).toEqual([]);

		harness.deps.surfaceReservations.delete(RUN_B.id);
		await movementService(harness).moveToWindow(FILES_CHAT, 'window-main');
		expect(harness.snapshot.surfaces[RUN_B.id]).toBeUndefined();
		expect(harness.snapshot.surfaces[CANONICAL_CHAT_SURFACE_ID]).toMatchObject({
			chatId: 'chat-b',
		});
	});

	test('still reorders a run inside its own window', async () => {
		const initial = layoutWith(
			{ type: 'register-surface', surface: RUN_A, windowId: 'window-files' },
			{
				type: 'register-surface',
				surface: portableSingletonDescriptor('git'),
				windowId: 'window-files',
			},
		);
		const harness = createPlacementHarness({ initial });

		await movementService(harness).moveToWindow(RUN_A.id, 'window-files');
		expect(windowTabs(harness.snapshot, 'window-files').order).toEqual([
			CANONICAL_FILES_SURFACE_ID,
			'singleton:git',
			RUN_A.id,
		]);
	});
});

describe('fitToHost', () => {
	function fitService(harness: ReturnType<typeof createPlacementHarness>) {
		const publication = { publish: vi.fn(), rollback: vi.fn() };
		const prepareChatSurfaceTransfer = vi.fn(() => publication);
		const service = new WorkspaceTabMovementService({
			...harness.deps,
			cancelPendingWindowPointerInteraction: () => {},
			currentWindowId: () => 'window-main',
		});
		service.registerChatSurfaceTransferPort({ prepareChatSurfaceTransfer });
		return { service, prepareChatSurfaceTransfer, publication };
	}

	function nonChatDestination(chatId: string | null = 'chat-b'): WorkspaceLayoutSnapshot {
		return layoutWith(
			{ type: 'set-window-chat', windowId: 'window-files', chatId },
			{
				type: 'register-surface',
				surface: portableSingletonDescriptor('git'),
				windowId: 'window-main',
			},
			{ type: 'remove-surface', surfaceId: CANONICAL_CHAT_SURFACE_ID },
		);
	}

	test.each(['chat-b', null])(
		'keeps the destination run when pruning a source Chat view (%s)',
		async (chatId) => {
			const initial = layoutWith(
				{ type: 'register-surface', surface: RUN_A, windowId: 'window-main' },
				{ type: 'set-window-chat', windowId: 'window-files', chatId },
			);
			const harness = createPlacementHarness({ initial });
			const { service, prepareChatSurfaceTransfer } = fitService(harness);

			await expect(service.fitToHost(() => ({ width: 300, height: 200 }))).resolves.toBe(true);

			expect(collectWindowNodes(harness.snapshot.desktopRoot)).toHaveLength(1);
			expect(windowTabs(harness.snapshot, 'window-main')).toEqual({
				order: [RUN_A.id, CANONICAL_FILES_SURFACE_ID],
				activeId: RUN_A.id,
				mru: [RUN_A.id, CANONICAL_FILES_SURFACE_ID],
			});
			expect(harness.snapshot.surfaces[RUN_A.id]).toEqual(RUN_A);
			expect(harness.snapshot.surfaces[CANONICAL_CHAT_SURFACE_ID]).toBeUndefined();
			expect(harness.snapshot.surfaces[FILES_CHAT]).toBeUndefined();
			expect(prepareChatSurfaceTransfer).not.toHaveBeenCalled();
		},
	);

	test('transfers a source run into a non-Chat destination without chat transfer', async () => {
		const initial = reduceWorkspaceLayout(nonChatDestination(), [
			{ type: 'register-surface', surface: RUN_A, windowId: 'window-files' },
		]);
		const harness = createPlacementHarness({ initial });
		const { service, prepareChatSurfaceTransfer } = fitService(harness);

		await expect(service.fitToHost(() => ({ width: 300, height: 200 }))).resolves.toBe(true);

		expect(windowTabs(harness.snapshot, 'window-main')).toEqual({
			order: ['singleton:git', RUN_A.id, CANONICAL_FILES_SURFACE_ID],
			activeId: 'singleton:git',
			mru: ['singleton:git', RUN_A.id, CANONICAL_FILES_SURFACE_ID],
		});
		expect(harness.snapshot.surfaces[RUN_A.id]).toEqual(RUN_A);
		expect(prepareChatSurfaceTransfer).not.toHaveBeenCalled();
	});

	test('transfers a non-empty source Chat into a non-Chat destination without selecting it', async () => {
		const harness = createPlacementHarness({ initial: nonChatDestination() });
		const { service, prepareChatSurfaceTransfer, publication } = fitService(harness);

		await expect(service.fitToHost(() => ({ width: 300, height: 200 }))).resolves.toBe(true);

		expect(prepareChatSurfaceTransfer).toHaveBeenCalledWith({
			sourceSurfaceId: FILES_CHAT,
			destinationSurfaceId: CANONICAL_CHAT_SURFACE_ID,
			chatId: 'chat-b',
		});
		expect(publication.publish).toHaveBeenCalledOnce();
		expect(windowTabs(harness.snapshot, 'window-main')).toEqual({
			order: ['singleton:git', CANONICAL_CHAT_SURFACE_ID, CANONICAL_FILES_SURFACE_ID],
			activeId: 'singleton:git',
			mru: ['singleton:git', CANONICAL_CHAT_SURFACE_ID, CANONICAL_FILES_SURFACE_ID],
		});
		expect(harness.snapshot.surfaces[CANONICAL_CHAT_SURFACE_ID]).toMatchObject({
			chatId: 'chat-b',
		});
		expect(harness.snapshot.surfaces[FILES_CHAT]).toBeUndefined();
	});

	test('moves an empty source Chat into a non-Chat destination without chat transfer', async () => {
		const harness = createPlacementHarness({ initial: nonChatDestination(null) });
		const { service, prepareChatSurfaceTransfer } = fitService(harness);

		await expect(service.fitToHost(() => ({ width: 300, height: 200 }))).resolves.toBe(true);

		expect(prepareChatSurfaceTransfer).not.toHaveBeenCalled();
		expect(windowTabs(harness.snapshot, 'window-main').order).toEqual([
			'singleton:git',
			CANONICAL_CHAT_SURFACE_ID,
			CANONICAL_FILES_SURFACE_ID,
		]);
		expect(harness.snapshot.surfaces[CANONICAL_CHAT_SURFACE_ID]).toMatchObject({ chatId: null });
	});

	test('defers a Chat transfer merge while the destination Chat surface id is reserved', async () => {
		const initial = nonChatDestination();
		const harness = createPlacementHarness({ initial });
		const { service, prepareChatSurfaceTransfer } = fitService(harness);
		harness.deps.surfaceReservations.add(CANONICAL_CHAT_SURFACE_ID);

		await expect(service.fitToHost(() => ({ width: 300, height: 200 }))).resolves.toBe(false);

		expect(harness.snapshot).toBe(initial);
		expect(prepareChatSurfaceTransfer).not.toHaveBeenCalled();

		harness.deps.surfaceReservations.delete(CANONICAL_CHAT_SURFACE_ID);
		await expect(service.fitToHost(() => ({ width: 300, height: 200 }))).resolves.toBe(true);
		expect(prepareChatSurfaceTransfer).toHaveBeenCalledOnce();
	});
});

describe.each(['existing', 'new'])('tab drag to a %s window', (destination) => {
	test.each(['before', 'inside'])(
		'cancels both interactions only after admission when refused %s commit',
		async (timing) => {
			const initial = layoutWith();
			const harness = createPlacementHarness({ initial });
			const cancelPointer = vi.fn();
			const reserved = harness.deps.windowReservations;
			if (timing === 'before') reserved.add('window-files');
			else {
				const commit = harness.deps.commitWithPresentationTarget;
				harness.deps.commitWithPresentationTarget = async (...args) => {
					reserved.add('window-files');
					return commit(...args);
				};
			}
			const service = movementService(harness, cancelPointer);
			if (destination === 'existing')
				await service.moveToWindow(CANONICAL_CHAT_SURFACE_ID, 'window-files');
			else await service.moveToNewWindow(CANONICAL_CHAT_SURFACE_ID, 'window-files', 'right');
			expect(harness.snapshot).toEqual(initial);
			expect(harness.present).not.toHaveBeenCalled();
			expect(harness.deps.cancelDrag).toHaveBeenCalledTimes(timing === 'before' ? 0 : 1);
			expect(cancelPointer).toHaveBeenCalledTimes(timing === 'before' ? 0 : 1);
		},
	);
});
