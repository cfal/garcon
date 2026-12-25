import { describe, expect, test, vi } from 'vitest';
import {
	ConversationPlacementService,
	findWorkspaceChatPlacement,
} from '../placement/conversation-placement';
import { canonicalWorkspaceSnapshot, CANONICAL_CHAT_SURFACE_ID } from '../canonical-layout';
import { reduceWorkspaceLayout } from '../workspace-layout.svelte';
import {
	chatViewSurfaceId,
	portableSingletonDescriptor,
} from '../surface-types';
import { createPlacementHarness } from './placement-test-harness';

test('presents a chat slot even if removed between publication and presentation', async () => {
	const harness = createPlacementHarness({ initial: canonicalWorkspaceSnapshot() });
	const id = chatViewSurfaceId('window-files');
	const service = new ConversationPlacementService({
		...harness.deps,
		commitWithPresentationTarget: async (...args) => {
			const committed = await harness.deps.commitWithPresentationTarget(...args);
			harness.publish([{ type: 'remove-surface', surfaceId: id }]);
			return committed;
		},
	});
	await expect(service.showInWindow({ kind: 'chat', chatId: 'child' }, 'window-files')).resolves.toBe(id);
	expect(harness.snapshot.surfaces[id]).toBeUndefined();
	expect(harness.present).toHaveBeenCalledExactlyOnceWith(id);
});

test('reuses a chat in another window while the anchor is reserved', async () => {
	const initial = canonicalWorkspaceSnapshot();
	const snapshot = {
		...initial,
		surfaces: {
			...initial.surfaces,
			[CANONICAL_CHAT_SURFACE_ID]: {
				id: CANONICAL_CHAT_SURFACE_ID,
				type: 'chat' as const,
				chatId: '1780000000000001',
			},
		},
	};
	const deps = {
		...createPlacementHarness({ initial: snapshot }).deps,
		isWindowReserved: (id) => id === 'window-files',
		isMobile: () => false,
		lastFocusedWindowId: () => 'window-files' as const,
		resolveWindow: (_snapshot, preferred) => preferred ?? 'window-main',
		commit: async () => {
			throw new Error('Reuse must not clear a chat');
		},
		commitWithPresentationTarget: async (plan) => {
			if (typeof plan === 'function') await plan(snapshot);
			return true;
		},
		prepareChatSurfaceTransfer: () => {
			throw new Error('Reuse must not move a chat');
		},
		resolveSplitAdmission: () => {
			throw new Error('Reuse must not split a window');
		},
		windowsFitHost: () => {
			throw new Error('Reuse must not measure a layout');
		},
		present: () => {},
	} satisfies ConstructorParameters<typeof ConversationPlacementService>[0];
	const service = new ConversationPlacementService(deps);
	await expect(service.openBeside('1780000000000001', 'window-files')).resolves.toBe('window-main');
});

test.each([
	{ windowId: 'window-main', kind: 'window' },
	{ windowId: 'window-files', kind: 'window' },
	{ windowId: 'window-main', kind: 'surface' },
	{ windowId: 'window-files', kind: 'surface' },
] as const)(
	'checks the $kind reservation in $windowId before preparing either swap transfer',
	async ({ windowId, kind }) => {
		const snapshot = reduceWorkspaceLayout(canonicalWorkspaceSnapshot(), [
			{ type: 'set-window-chat', windowId: 'window-main', chatId: 'chat-a' },
			{ type: 'set-window-chat', windowId: 'window-files', chatId: 'chat-b' },
		]);
		const prepareChatSurfaceTransfer = vi.fn(() => null);
		const present = vi.fn();
		const deps = {
			...createPlacementHarness({ initial: snapshot }).deps,
			isSurfaceReserved: (id) => kind === 'surface' && id === chatViewSurfaceId(windowId),
			isWindowReserved: (id) => kind === 'window' && id === windowId,
			isMobile: () => false,
			lastFocusedWindowId: () => 'window-files' as const,
			resolveWindow: (_snapshot, preferred) => preferred ?? 'window-main',
			commit: async () => {
				throw new Error('Unexpected commit');
			},
			commitWithPresentationTarget: async (plan, _target, options) => {
				if (typeof plan === 'function') plan(snapshot);
				options?.publication?.publish();
				return true;
			},
			prepareChatSurfaceTransfer,
			resolveSplitAdmission: () => {
				throw new Error('Unexpected split');
			},
			windowsFitHost: () => {
				throw new Error('Unexpected measurement');
			},
			present,
		} satisfies ConstructorParameters<typeof ConversationPlacementService>[0];
		const swapping = new ConversationPlacementService(deps).swapIntoWindow(
			{ kind: 'chat', chatId: 'chat-a' },
			'window-files',
			{ kind: 'chat', chatId: 'chat-b' },
		);
		if (windowId === 'window-main') await expect(swapping).rejects.toThrow('Failed to open view');
		else {
			await expect(swapping).resolves.toBe(CANONICAL_CHAT_SURFACE_ID);
			expect(present).toHaveBeenCalledWith(CANONICAL_CHAT_SURFACE_ID);
		}
		expect(prepareChatSurfaceTransfer).not.toHaveBeenCalled();
	},
);

function delegateLayout(mutations: Parameters<typeof reduceWorkspaceLayout>[1] = []) {
	return reduceWorkspaceLayout(canonicalWorkspaceSnapshot(), [
		{ type: 'set-window-chat', windowId: 'window-main', chatId: 'chat-a' },
		{ type: 'set-window-chat', windowId: 'window-files', chatId: 'chat-b' },
		...mutations,
	]);
}

const delegateSource = {
	sourceSurfaceId: CANONICAL_CHAT_SURFACE_ID,
	sourceChatId: 'chat-a',
	windowId: 'window-main' as const,
	mobile: false,
	isCurrent: () => true,
};

describe('openRelated', () => {
	test('accepts a presented source and swaps the target Chat into its window', async () => {
		const harness = createPlacementHarness({ initial: delegateLayout() });
		const service = new ConversationPlacementService(harness.deps);

		await expect(
			service.openRelated({ ...delegateSource, target: { kind: 'chat', chatId: 'chat-b' }, swap: true }),
		).resolves.toBe(CANONICAL_CHAT_SURFACE_ID);
		expect(findWorkspaceChatPlacement(harness.snapshot, 'chat-b')).toEqual({
			surfaceId: CANONICAL_CHAT_SURFACE_ID,
			windowId: 'window-main',
		});
		expect(findWorkspaceChatPlacement(harness.snapshot, 'chat-a')?.windowId).toBe('window-files');
		expect(harness.transfers).toEqual([
			{
				sourceSurfaceId: chatViewSurfaceId('window-files'),
				destinationSurfaceId: CANONICAL_CHAT_SURFACE_ID,
				chatId: 'chat-b',
			},
			{
				sourceSurfaceId: CANONICAL_CHAT_SURFACE_ID,
				destinationSurfaceId: chatViewSurfaceId('window-files'),
				chatId: 'chat-a',
			},
		]);
	});

	test('focuses the target Chat where it is when swap is off', async () => {
		const harness = createPlacementHarness({ initial: delegateLayout() });
		const service = new ConversationPlacementService(harness.deps);

		await expect(
			service.openRelated({ ...delegateSource, target: { kind: 'chat', chatId: 'chat-b' }, swap: false }),
		).resolves.toBe(chatViewSurfaceId('window-files'));
		expect(findWorkspaceChatPlacement(harness.snapshot, 'chat-b')?.windowId).toBe('window-files');
		expect(findWorkspaceChatPlacement(harness.snapshot, 'chat-a')?.windowId).toBe('window-main');
		expect(harness.transfers).toEqual([]);
	});

	test('shows the target Chat on the mobile screen when the source Chat is that screen', async () => {
		const harness = createPlacementHarness({ initial: delegateLayout(), mobile: true });
		const service = new ConversationPlacementService(harness.deps);

		await expect(
			service.openRelated({
				...delegateSource,
				mobile: true,
				target: { kind: 'chat', chatId: 'chat-b' },
				swap: true,
			}),
		).resolves.toBe(chatViewSurfaceId('window-files'));
		expect(harness.snapshot.mobileActiveSurfaceId).toBe(chatViewSurfaceId('window-files'));
		expect(harness.transfers).toEqual([]);
	});

	test.each([
		{
			name: 'another tab is active in the source window',
			mutations: [
				{
					type: 'register-surface' as const,
					surface: portableSingletonDescriptor('git'),
					windowId: 'window-main' as const,
				},
				{
					type: 'activate-window-tab' as const,
					windowId: 'window-main' as const,
					surfaceId: 'singleton:git' as string,
				},
			],
		},
		{
			name: 'the source window shows another Chat',
			mutations: [
				{ type: 'set-window-chat' as const, windowId: 'window-main' as const, chatId: 'chat-c' },
			],
		},
	])('resolves null without publishing when $name', async ({ mutations }) => {
		const initial = delegateLayout(mutations);
		const harness = createPlacementHarness({ initial });
		const service = new ConversationPlacementService(harness.deps);

		await expect(
			service.openRelated({ ...delegateSource, target: { kind: 'chat', chatId: 'chat-b' }, swap: true }),
		).resolves.toBeNull();
		expect(harness.snapshot).toBe(initial);
		expect(harness.transfers).toEqual([]);
	});

	test('resolves null when the request is no longer current or the presentation mode changed', async () => {
		const initial = delegateLayout();
		const current = createPlacementHarness({ initial });
		await expect(
			new ConversationPlacementService(current.deps).openRelated({
				...delegateSource,
				target: { kind: 'chat', chatId: 'chat-b' },
				swap: true,
				isCurrent: () => false,
			}),
		).resolves.toBeNull();
		expect(current.snapshot).toBe(initial);

		const switched = createPlacementHarness({ initial, mobile: true });
		await expect(
			new ConversationPlacementService(switched.deps).openRelated({
				...delegateSource,
				target: { kind: 'chat', chatId: 'chat-b' },
				swap: true,
			}),
		).resolves.toBeNull();
		expect(switched.snapshot).toBe(initial);
	});
});
