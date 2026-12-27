import { describe, expect, it } from 'vitest';
import type { ChatSessionRecord } from '$lib/chat/sessions/chat-session-types';
import {
	buildSidebarChatListProjection,
	sidebarGroupCollapseKey,
} from '../../../sidebar/display/sidebar-row-model';
import {
	resolveAdjacentChatId,
	conversationRouteKey,
	focusedConversationTarget,
	uncommittedChatAnchorWindowId,
	reduceFocusedConversationRoute,
	removedPresentedRunRoute,
	trackPresentedRunRoute,
	INITIAL_FOCUSED_CONVERSATION_ROUTE_SYNC,
	type FocusedConversationTarget,
	type FocusedConversationRouteSyncState,
} from '../app-shell-chat-navigation';
import { canonicalWorkspaceSnapshot } from '$lib/workspace/canonical-layout.js';
import {
	chatViewSurfaceId,
	portableSingletonDescriptor,
	workflowRunSurface,
	type WorkspaceLayoutSnapshot,
} from '$lib/workspace/surface-types.js';
import { reduceWorkspaceLayout } from '$lib/workspace/workspace-layout.svelte.js';
import { planConversationClose } from '$lib/workspace/workspace-conversation-close.js';
import { windowIdOfSurface, windowNodeById } from '$lib/workspace/window-tree.js';
import { projectionInput, delegated } from '$lib/sidebar/display/__tests__/sidebar-fixtures';

function chat(
	id: string,
	options: Partial<Pick<ChatSessionRecord, 'isPinned' | 'isArchived' | 'lastActivityAt'>> = {},
): ChatSessionRecord {
	return {
		id,
		parentChatId: null,
		lineage: null,
		projectPath: '/repo',
		orderGroup: 'normal',
		title: id,
		agentId: 'claude',
		model: 'sonnet',
		permissionMode: 'default',
		thinkingMode: 'none',
		agentSettings: { ownerId: 'claude', schemaVersion: 1, values: {} },
		createdAt: null,
		lastActivityAt: options.lastActivityAt ?? null,
		lastReadAt: null,
		isPinned: options.isPinned ?? false,
		isArchived: options.isArchived ?? false,
		isProcessing: false,
		processingPhase: null,
		isUnread: false,
		activityStatus: null,
		canReloadFromNativeHistory: false,
		status: 'running',
		agentOwnershipEpoch: 'epoch-1',
		tags: [],
	};
}

describe('resolveAdjacentChatId', () => {
	it.each([false, true])(
		'anchors hidden selections on collapsed group headers (child scope=%s)',
		(nested) => {
			const chats = nested
				? [
						chat('parent'),
						delegated('before', 'parent', { executorId: 'a' }),
						delegated('selected', 'parent', { executorId: 'b' }),
						delegated('after', 'parent', { executorId: 'c' }),
					]
				: ['before', 'selected', 'after'].map((id, index) => ({
						...chat(id),
						executorId: ['a', 'b', 'c'][index],
					}));
			const { rowModel } = buildSidebarChatListProjection(
				projectionInput(chats, {
					groupingFields: [{ field: 'executor', enabled: true }],
					executorOrder: ['local', 'a', 'b', 'c'],
					collapsedProjectKeys: new Set([
						sidebarGroupCollapseKey(nested ? 'parent' : null, [['executor', 'b']]),
					]),
				}),
			);
			expect(rowModel.visibleChatIds).not.toContain('selected');
			for (const offset of [-1, 1] as const) {
				expect(
					resolveAdjacentChatId({
						selectedChatId: 'selected',
						displayedChatIds: rowModel.visibleChatIds,
						displayedRows: rowModel.rows,
						fallbackOrder: [],
						offset,
					}),
				).toBe(offset === -1 ? 'before' : 'after');
			}
		},
	);
	it.each([
		{ mode: 'explicit', collapse: { collapsedProjectKeys: new Set(['delegation:parent']) } },
		{ mode: 'default', collapse: { collapseDelegatedChatsByDefault: true } },
	])('anchors a hidden selection on its visible parent ($mode collapse)', ({ collapse }) => {
		const chats = [
			chat('before'),
			chat('parent'),
			{ ...chat('child'), parentChatId: 'parent', lineage: null },
			chat('after'),
		];
		const { rowModel } = buildSidebarChatListProjection(
			projectionInput(chats, {
				groupingFields: [],
				currentTime: new Date('2026-01-01'),
				...collapse,
			}),
		);
		expect(rowModel.visibleChatIds).toEqual(['before', 'parent', 'after']);
		for (const offset of [-1, 1] as const) {
			expect(
				resolveAdjacentChatId({
					selectedChatId: 'child',
					displayedChatIds: rowModel.visibleChatIds,
					displayedRows: rowModel.rows,
					fallbackOrder: [],
					offset,
				}),
			).toBe(offset === -1 ? 'before' : 'after');
		}
		expect(
			resolveAdjacentChatId({
				selectedChatId: 'missing',
				displayedChatIds: rowModel.visibleChatIds,
				displayedRows: rowModel.rows,
				fallbackOrder: ['missing', 'after'],
				offset: 1,
			}),
		).toBeNull();
	});

	it.each([false, true])(
		'follows configured executor order with a collapsed executor=%s',
		(collapsed) => {
			const chats = [
				{ ...chat('remote-a'), executorId: 'worker-a' },
				chat('local'),
				{ ...chat('remote-b'), executorId: 'worker-b' },
			];
			const { rowModel } = buildSidebarChatListProjection({
				allChats: chats,
				executorOrder: ['local', 'worker-b', 'worker-a'],
				collapsedProjectKeys: new Set(
					collapsed ? [sidebarGroupCollapseKey(null, [['executor', 'worker-b']])] : [],
				),
				groupingFields: [
					{ field: 'executor', enabled: true },
					{ field: 'project', enabled: true },
				],
				nestDelegatedChats: false,
				currentTime: new Date('2025-06-01T12:00:00.000Z'),
				inactivityDuration: '3-days',
				sortMode: 'manual',
				pinnedInsertPosition: 'top',
			});
			expect(rowModel.visibleChatIds).toEqual(
				collapsed ? ['local', 'remote-a'] : ['local', 'remote-b', 'remote-a'],
			);
			expect(
				resolveAdjacentChatId({
					selectedChatId: 'local',
					displayedChatIds: rowModel.visibleChatIds,
					fallbackOrder: chats.map((entry) => entry.id),
					offset: 1,
				}),
			).toBe(collapsed ? 'remote-a' : 'remote-b');
		},
	);

	it('follows displayed sidebar order when pinned chats are hoisted', () => {
		const chats = [chat('normal-a'), chat('normal-b'), chat('pinned-c', { isPinned: true })];
		const displayedChatIds = buildSidebarChatListProjection({
			allChats: chats,
			groupingFields: [],
			nestDelegatedChats: false,
			currentTime: new Date('2025-06-01T12:00:00.000Z'),
			inactivityDuration: '3-days',
			sortMode: 'manual',
			pinnedInsertPosition: 'top',
		}).rowModel.visibleChatIds;

		expect(displayedChatIds).toEqual(['pinned-c', 'normal-a', 'normal-b']);
		expect(
			resolveAdjacentChatId({
				selectedChatId: 'normal-a',
				displayedChatIds,
				fallbackOrder: ['normal-a', 'normal-b', 'pinned-c'],
				offset: -1,
			}),
		).toBe('pinned-c');
	});

	it('follows activity sections and the configured inactivity duration', () => {
		const chats = [
			chat('inactive-a'),
			chat('active-b', { lastActivityAt: '2025-05-22T12:00:00.000Z' }),
			chat('pinned-c', { isPinned: true }),
			chat('archived-d', { isArchived: true }),
		];
		const input = {
			allChats: chats,
			groupingFields: [{ field: 'activity' as const, enabled: true }],
			nestDelegatedChats: false,
			currentTime: new Date('2025-06-01T12:00:00.000Z'),
			sortMode: 'manual',
			pinnedInsertPosition: 'top',
		} as const;

		expect(
			buildSidebarChatListProjection({ ...input, inactivityDuration: '2-weeks' }).rowModel
				.visibleChatIds,
		).toEqual(['pinned-c', 'active-b', 'inactive-a', 'archived-d']);
		expect(
			buildSidebarChatListProjection({ ...input, inactivityDuration: '5-days' }).rowModel
				.visibleChatIds,
		).toEqual(['pinned-c', 'inactive-a', 'active-b', 'archived-d']);
	});

	it('follows recent activity order within an activity section', () => {
		const displayedChatIds = buildSidebarChatListProjection({
			allChats: [
				chat('older', { lastActivityAt: '2025-05-30T12:00:00.000Z' }),
				chat('newer', { lastActivityAt: '2025-05-31T12:00:00.000Z' }),
			],
			groupingFields: [{ field: 'activity' as const, enabled: true }],
			nestDelegatedChats: false,
			currentTime: new Date('2025-06-01T12:00:00.000Z'),
			inactivityDuration: '3-days',
			sortMode: 'recent',
			pinnedInsertPosition: 'top',
		}).rowModel.visibleChatIds;

		expect(displayedChatIds).toEqual(['newer', 'older']);
		expect(
			resolveAdjacentChatId({
				selectedChatId: 'newer',
				displayedChatIds,
				fallbackOrder: ['older', 'newer'],
				offset: 1,
			}),
		).toBe('older');
	});

	it('follows oldest-first pinned activity when pins are added at the bottom', () => {
		const displayedChatIds = buildSidebarChatListProjection({
			allChats: [
				chat('pinned-newer', {
					isPinned: true,
					lastActivityAt: '2025-05-31T12:00:00.000Z',
				}),
				chat('normal-newer', { lastActivityAt: '2025-05-31T12:00:00.000Z' }),
				chat('pinned-older', {
					isPinned: true,
					lastActivityAt: '2025-05-30T12:00:00.000Z',
				}),
				chat('normal-older', { lastActivityAt: '2025-05-30T12:00:00.000Z' }),
			],
			groupingFields: [],
			nestDelegatedChats: false,
			currentTime: new Date('2025-06-01T12:00:00.000Z'),
			inactivityDuration: '3-days',
			sortMode: 'recent',
			pinnedInsertPosition: 'bottom',
		}).rowModel.visibleChatIds;

		expect(displayedChatIds).toEqual([
			'pinned-older',
			'pinned-newer',
			'normal-newer',
			'normal-older',
		]);
		expect(
			resolveAdjacentChatId({
				selectedChatId: 'pinned-older',
				displayedChatIds,
				fallbackOrder: [],
				offset: 1,
			}),
		).toBe('pinned-newer');
	});

	it('falls back to raw session order when the sidebar is unmounted', () => {
		expect(
			resolveAdjacentChatId({
				selectedChatId: 'normal-b',
				displayedChatIds: null,
				fallbackOrder: ['normal-a', 'normal-b', 'pinned-c'],
				offset: -1,
			}),
		).toBe('normal-a');
	});

	it('does not fall back when the mounted sidebar has filtered out the selected chat', () => {
		expect(
			resolveAdjacentChatId({
				selectedChatId: 'normal-a',
				displayedChatIds: ['normal-b'],
				fallbackOrder: ['normal-a', 'normal-b'],
				offset: 1,
			}),
		).toBeNull();
	});
});

describe('focusedConversationTarget and reduceFocusedConversationRoute', () => {
	const mainChat = {
		id: chatViewSurfaceId('window-main'),
		type: 'chat' as const,
		chatId: 'chat-main',
	};
	const leftRun = workflowRunSurface('run-left');
	const rightRun = workflowRunSurface('run-right');

	function snapshotWith(
		leftActive: string,
		rightActive: string,
		mobileActive: string,
	): WorkspaceLayoutSnapshot {
		return {
			...canonicalWorkspaceSnapshot(),
			desktopRoot: {
				type: 'partition',
				id: 'partition-pair',
				direction: 'horizontal',
				ratio: 0.5,
				children: [
					{
						type: 'window',
						id: 'window-main',
						tabs: {
							order: [mainChat.id, leftRun.id, 'singleton:files'],
							activeId: leftActive,
							mru: [
								leftActive,
								...[mainChat.id, leftRun.id, 'singleton:files'].filter((id) => id !== leftActive),
							],
						},
					},
					{
						type: 'window',
						id: 'window-right',
						tabs: {
							order: [rightRun.id, 'singleton:files'],
							activeId: rightActive,
							mru: [
								rightActive,
								...[rightRun.id, 'singleton:files'].filter((id) => id !== rightActive),
							],
						},
					},
				],
			},
			surfaces: {
				[mainChat.id]: mainChat,
				[leftRun.id]: leftRun,
				[rightRun.id]: rightRun,
				'singleton:files': { id: 'singleton:files', type: 'singleton', kind: 'files' },
			},
			mobileActiveSurfaceId: mobileActive,
		};
	}

	function routeStep(
		state: FocusedConversationRouteSyncState,
		input: {
			routeKey: string;
			target: { kind: 'chat'; chatId: string } | { kind: 'run'; runId: string } | null;
			routeChatId?: string | null;
			routeRunId?: string | null;
			routeIsInternal?: boolean;
			internalRouteKey?: string | null;
			pendingChatTarget?: string | null;
			externalRoutePending?: boolean;
		},
	) {
		return reduceFocusedConversationRoute(state, {
			routeKey: input.routeKey,
			target: input.target,
			routeChatId: input.routeChatId,
			routeRunId: input.routeRunId ?? null,
			routeIsInternal: input.routeIsInternal ?? false,
			internalRouteKey: input.internalRouteKey ?? null,
			pendingChatTarget: input.pendingChatTarget ?? null,
			externalRoutePending: input.externalRoutePending ?? false,
			runRouteReady: true,
		});
	}

	it('resolves the focused chat or run target and filters missing chats', () => {
		const chatActive = snapshotWith(mainChat.id, rightRun.id, mainChat.id);
		const targetOf = (
			snapshot: WorkspaceLayoutSnapshot,
			currentWindowId: 'window-main' | 'window-right',
			isMobile: boolean,
			hasChat: (chatId: string) => boolean,
		) => focusedConversationTarget({ snapshot, currentWindowId, isMobile, hasChat });

		expect(targetOf(chatActive, 'window-main', false, () => true)).toEqual({
			kind: 'chat',
			chatId: 'chat-main',
		});
		expect(targetOf(chatActive, 'window-main', false, () => false)).toBeNull();
		expect(targetOf(chatActive, 'window-right', false, () => true)).toEqual({
			kind: 'run',
			runId: 'run-right',
		});
		const mobileRun = snapshotWith(mainChat.id, rightRun.id, rightRun.id);
		expect(targetOf(mobileRun, 'window-main', true, () => true)).toEqual({
			kind: 'run',
			runId: 'run-right',
		});
		expect(targetOf(chatActive, 'window-right', true, () => true)).toEqual({
			kind: 'chat',
			chatId: 'chat-main',
		});
		const ancillary = snapshotWith(mainChat.id, 'singleton:files', mainChat.id);
		expect(targetOf(ancillary, 'window-right', false, () => true)).toBeNull();
	});

	it('namespaces shared route echo keys by target kind', () => {
		expect(conversationRouteKey('chat', 'same-id')).not.toBe(
			conversationRouteKey('run', 'same-id'),
		);
	});

	it('syncs returning from a run to the same already-remembered chat after direct placement', () => {
		const onChat = routeStep(INITIAL_FOCUSED_CONVERSATION_ROUTE_SYNC, {
			routeKey: '/chat/chat-a',
			target: { kind: 'chat', chatId: 'chat-a' },
			routeChatId: 'chat-a',
		});
		expect(onChat.target).toBeNull();

		const runOpened = routeStep(onChat.state, {
			routeKey: '/chat/chat-a',
			target: { kind: 'run', runId: 'run-1' },
			routeChatId: 'chat-a',
		});
		expect(runOpened.target).toEqual({ kind: 'run', runId: 'run-1' });

		const runRouted = routeStep(runOpened.state, {
			routeKey: '/?workflowRun=run-1',
			target: { kind: 'run', runId: 'run-1' },
			routeRunId: 'run-1',
		});
		expect(runRouted.target).toBeNull();

		const returnedToChat = routeStep(runRouted.state, {
			routeKey: '/?workflowRun=run-1',
			target: { kind: 'chat', chatId: 'chat-a' },
			routeRunId: 'run-1',
		});
		expect(returnedToChat.target).toEqual({ kind: 'chat', chatId: 'chat-a' });

		const settled = routeStep(returnedToChat.state, {
			routeKey: '/chat/chat-a',
			target: { kind: 'chat', chatId: 'chat-a' },
			routeChatId: 'chat-a',
		});
		expect(settled.target).toBeNull();
	});

	it('never lets a stale focused target override direct chat or back/forward run navigation', () => {
		const onRun = routeStep(INITIAL_FOCUSED_CONVERSATION_ROUTE_SYNC, {
			routeKey: '/?workflowRun=run-1',
			target: { kind: 'run', runId: 'run-1' },
			routeRunId: 'run-1',
		}).state;

		const directChatUrl = routeStep(onRun, {
			routeKey: '/chat/chat-2',
			target: { kind: 'run', runId: 'run-1' },
			routeChatId: 'chat-2',
			pendingChatTarget: 'chat-2',
		});
		expect(directChatUrl.target).toBeNull();

		const chatPlaced = routeStep(directChatUrl.state, {
			routeKey: '/chat/chat-2',
			target: { kind: 'chat', chatId: 'chat-2' },
			routeChatId: 'chat-2',
		});
		expect(chatPlaced.target).toBeNull();

		const backToOtherRun = routeStep(chatPlaced.state, {
			routeKey: '/?workflowRun=run-3',
			target: { kind: 'chat', chatId: 'chat-2' },
			routeChatId: undefined,
			routeRunId: 'run-3',
			externalRoutePending: true,
		});
		expect(backToOtherRun.target).toBeNull();

		const runThreeShown = routeStep(backToOtherRun.state, {
			routeKey: '/?workflowRun=run-3',
			target: { kind: 'run', runId: 'run-3' },
			routeRunId: 'run-3',
		});
		expect(runThreeShown.target).toBeNull();
	});

	it('suppresses focus sync during explicit chat clicks and emits once per later run focus', () => {
		let state = routeStep(INITIAL_FOCUSED_CONVERSATION_ROUTE_SYNC, {
			routeKey: '/chat/chat-a',
			target: { kind: 'chat', chatId: 'chat-a' },
			routeChatId: 'chat-a',
		}).state;

		const duringClick = routeStep(state, {
			routeKey: '/chat/chat-a',
			target: { kind: 'run', runId: 'run-temp' },
			routeChatId: 'chat-a',
			pendingChatTarget: 'chat-a',
		});
		state = duringClick.state;
		expect(duringClick.target).toBeNull();

		const afterClick = routeStep(state, {
			routeKey: '/chat/chat-a',
			target: { kind: 'chat', chatId: 'chat-a' },
			routeChatId: 'chat-a',
		});
		state = afterClick.state;
		expect(afterClick.target).toBeNull();

		const laterRun = routeStep(state, {
			routeKey: '/chat/chat-a',
			target: { kind: 'run', runId: 'run-9' },
			routeChatId: 'chat-a',
		});
		expect(laterRun.target).toEqual({ kind: 'run', runId: 'run-9' });
		expect(
			routeStep(laterRun.state, {
				routeKey: '/chat/chat-a',
				target: { kind: 'run', runId: 'run-9' },
				routeChatId: 'chat-a',
			}).target,
		).toBeNull();
	});

	it('does not advance targetKey past focus skipped by pending chat or external gates', () => {
		const base: { routeKey: string; routeChatId: string | null } = {
			routeKey: '/chat/chat-a',
			routeChatId: 'chat-a',
		};
		const baseline = routeStep(INITIAL_FOCUSED_CONVERSATION_ROUTE_SYNC, {
			routeKey: base.routeKey,
			routeChatId: base.routeChatId,
			target: { kind: 'chat', chatId: 'chat-a' },
		}).state;

		const externalSkip = routeStep(baseline, {
			...base,
			target: { kind: 'run', runId: 'run-1' },
			externalRoutePending: true,
		});
		expect(externalSkip.target).toBeNull();
		expect(externalSkip.state.targetKey).toBe('chat:chat-a');

		const externalSettled = routeStep(externalSkip.state, {
			...base,
			target: { kind: 'run', runId: 'run-1' },
		});
		expect(externalSettled.target).toEqual({ kind: 'run', runId: 'run-1' });

		const pendingChatSkip = routeStep(baseline, {
			...base,
			target: { kind: 'chat', chatId: 'chat-b' },
			pendingChatTarget: 'chat-other',
		});
		expect(pendingChatSkip.target).toBeNull();
		expect(pendingChatSkip.state.targetKey).toBe('chat:chat-a');

		const pendingChatCleared = routeStep(pendingChatSkip.state, {
			routeKey: base.routeKey,
			routeChatId: undefined,
			target: { kind: 'chat', chatId: 'chat-b' },
		});
		expect(pendingChatCleared.target).toEqual({ kind: 'chat', chatId: 'chat-b' });
	});

	it('acknowledges an explicit pending chat matching focus without navigating twice after settle', () => {
		const baseline = routeStep(INITIAL_FOCUSED_CONVERSATION_ROUTE_SYNC, {
			routeKey: '/chat/chat-a',
			routeChatId: 'chat-a',
			target: { kind: 'chat', chatId: 'chat-a' },
		}).state;

		const duringSameChat = routeStep(baseline, {
			routeKey: '/chat/chat-a',
			routeChatId: 'chat-a',
			target: { kind: 'chat', chatId: 'chat-b' },
			pendingChatTarget: 'chat-b',
		});
		expect(duringSameChat.target).toBeNull();
		expect(duringSameChat.state.targetKey).toBe('chat:chat-b');

		const afterSettle = routeStep(duringSameChat.state, {
			routeKey: '/chat/chat-b',
			routeChatId: 'chat-b',
			target: { kind: 'chat', chatId: 'chat-b' },
		});
		expect(afterSettle.target).toBeNull();
	});

	it('emits new focus that changes in the same flush as an internal route-key change', () => {
		const baseline = routeStep(INITIAL_FOCUSED_CONVERSATION_ROUTE_SYNC, {
			routeKey: '/chat/chat-a',
			routeChatId: 'chat-a',
			target: { kind: 'chat', chatId: 'chat-a' },
		}).state;

		const sameFlushInternal = routeStep(baseline, {
			routeKey: '/chat/chat-other',
			routeChatId: 'chat-other',
			routeIsInternal: true,
			target: { kind: 'run', runId: 'run-b' },
		});
		expect(sameFlushInternal.target).toEqual({ kind: 'run', runId: 'run-b' });

		const alreadyNavigating = routeStep(baseline, {
			routeKey: '/chat/chat-other',
			routeChatId: 'chat-other',
			routeIsInternal: true,
			internalRouteKey: 'run:run-b',
			target: { kind: 'run', runId: 'run-b' },
		});
		expect(alreadyNavigating.target).toBeNull();
	});

	it('preserves true external route changes without yielding to an old focused target', () => {
		const baseline = routeStep(INITIAL_FOCUSED_CONVERSATION_ROUTE_SYNC, {
			routeKey: '/chat/chat-a',
			routeChatId: 'chat-a',
			target: { kind: 'chat', chatId: 'chat-a' },
		}).state;

		const externalChat = routeStep(baseline, {
			routeKey: '/chat/chat-external',
			routeChatId: 'chat-external',
			routeIsInternal: false,
			target: { kind: 'run', runId: 'run-old' },
		});
		expect(externalChat.target).toBeNull();

		const stillOldFocus = routeStep(externalChat.state, {
			routeKey: '/chat/chat-external',
			routeChatId: 'chat-external',
			target: { kind: 'run', runId: 'run-old' },
		});
		expect(stillOldFocus.target).toBeNull();
	});
});

describe('removedPresentedRunRoute', () => {
	const vacantChatId = chatViewSurfaceId('window-main');
	const files = portableSingletonDescriptor('files');
	const runSurface = workflowRunSurface('run-left');
	const run: FocusedConversationTarget = { kind: 'run', runId: 'run-left' };

	function presentedRunSnapshot(): WorkspaceLayoutSnapshot {
		return reduceWorkspaceLayout(canonicalWorkspaceSnapshot(), [
			{ type: 'move-tab', surfaceId: files.id, destinationWindowId: 'window-main' },
			{ type: 'register-surface', surface: runSurface, windowId: 'window-main' },
			{ type: 'activate-window-tab', windowId: 'window-main', surfaceId: runSurface.id },
		]);
	}

	function snapshotAfterRunClose(focused: string): WorkspaceLayoutSnapshot {
		const presented = presentedRunSnapshot();
		const close = planConversationClose(presented, runSurface);
		if (!close) throw new Error('Expected a close plan for the final run');
		return reduceWorkspaceLayout(presented, [
			...close.mutations,
			{ type: 'activate-window-tab', windowId: 'window-main', surfaceId: focused },
			{ type: 'set-mobile-presentation', activeId: focused, returnStack: [] },
		]);
	}

	function vacate(
		snapshot: WorkspaceLayoutSnapshot,
		overrides: Partial<Parameters<typeof removedPresentedRunRoute>[0]> = {},
	) {
		return removedPresentedRunRoute({
			snapshot,
			currentWindowId: 'window-main',
			isMobile: false,
			presentedRunId: 'run-left',
			routeRunId: 'run-left',
			pendingRunId: null,
			...overrides,
		});
	}

	const presented = () =>
		trackPresentedRunRoute({ presentedRunId: null, routeRunId: 'run-left', target: run });

	it('vacates the route of a previously presented run replaced by an empty Chat view', () => {
		expect(presented()).toBe('run-left');
		const closed = snapshotAfterRunClose(vacantChatId);
		expect(vacate(closed)).toBe('restore-last-chat');
		expect(vacate(closed, { routeRunId: null, pendingRunId: 'run-left' })).toBe(
			'restore-last-chat',
		);
	});

	it('keeps a direct run URL that has not presented the run', () => {
		const closed = snapshotAfterRunClose(vacantChatId);
		expect(vacate(closed, { presentedRunId: null })).toBeNull();
		expect(vacate(closed, { presentedRunId: 'run-other' })).toBeNull();
		expect(vacate(closed, { routeRunId: null })).toBeNull();
	});

	it('keeps the run URL while the run remains placed', () => {
		const placed = reduceWorkspaceLayout(presentedRunSnapshot(), [
			{ type: 'activate-window-tab', windowId: 'window-main', surfaceId: files.id },
		]);
		expect(windowIdOfSurface(placed.desktopRoot, runSurface.id)).toBe('window-main');
		expect(windowNodeById(placed.desktopRoot, 'window-main')?.tabs.activeId).toBe(files.id);
		expect(vacate(placed)).toBeNull();
	});

	it('releases the run URL after auxiliary focus without restoring a Chat over the auxiliary tab', () => {
		const afterAuxiliaryFocus = trackPresentedRunRoute({
			presentedRunId: presented(),
			routeRunId: 'run-left',
			target: null,
		});
		expect(afterAuxiliaryFocus).toBe('run-left');
		expect(vacate(snapshotAfterRunClose(files.id), { presentedRunId: afterAuxiliaryFocus })).toBe(
			'hold-presentation',
		);
	});

	it('forgets the presented run once its route changes', () => {
		const presentedRun = presented();
		expect(
			trackPresentedRunRoute({ presentedRunId: presentedRun, routeRunId: null, target: null }),
		).toBeNull();
		expect(
			trackPresentedRunRoute({
				presentedRunId: presentedRun,
				routeRunId: 'run-right',
				target: null,
			}),
		).toBeNull();
		expect(
			trackPresentedRunRoute({
				presentedRunId: null,
				routeRunId: 'run-right',
				target: { kind: 'run', runId: 'run-right' },
			}),
		).toBe('run-right');
	});

	it('follows the mobile presentation', () => {
		const auxiliary = snapshotAfterRunClose(files.id);
		const mobileVacant = reduceWorkspaceLayout(auxiliary, [
			{ type: 'set-mobile-presentation', activeId: vacantChatId, returnStack: [] },
		]);
		expect(vacate(mobileVacant, { isMobile: true })).toBe('restore-last-chat');
		expect(vacate(auxiliary, { isMobile: true })).toBe('hold-presentation');
	});
});

describe('uncommittedChatAnchorWindowId', () => {
	const surfaceA = chatViewSurfaceId('window-main');
	const surfaceB = chatViewSurfaceId('window-right');
	const files = portableSingletonDescriptor('files');
	const run = workflowRunSurface('run-1');
	const descriptorA = { id: surfaceA, type: 'chat' as const, chatId: 'chat-a' };
	const descriptorB = { id: surfaceB, type: 'chat' as const, chatId: 'chat-b' };

	function splitSnapshot(
		leftActive: string = surfaceA,
		rightActive: string = surfaceB,
		fullscreenWindowId: `window-${string}` | null = null,
	): WorkspaceLayoutSnapshot {
		return {
			...canonicalWorkspaceSnapshot(),
			fullscreenWindowId,
			desktopRoot: {
				type: 'partition',
				id: 'partition-anchor-pair',
				direction: 'horizontal',
				ratio: 0.5,
				children: [
					{
						type: 'window',
						id: 'window-main',
						tabs: {
							order: [surfaceA, files.id],
							activeId: leftActive,
							mru: [leftActive, ...[surfaceA, files.id].filter((id) => id !== leftActive)],
						},
					},
					{
						type: 'window',
						id: 'window-right',
						tabs: {
							order: [surfaceB, run.id],
							activeId: rightActive,
							mru: [rightActive, ...[surfaceB, run.id].filter((id) => id !== rightActive)],
						},
					},
				],
			},
			surfaces: {
				[surfaceA]: descriptorA,
				[surfaceB]: descriptorB,
				[files.id]: files,
				[run.id]: run,
			},
			mobileActiveSurfaceId: surfaceB,
		};
	}

	function pendingFocus(
		snapshot: WorkspaceLayoutSnapshot,
		options: {
			currentWindowId?: 'window-main' | 'window-right';
			isMobile?: boolean;
			composerAnchorSurfaceId?: ReturnType<typeof chatViewSurfaceId> | null;
		} = {},
	) {
		return uncommittedChatAnchorWindowId({
			snapshot,
			currentWindowId: options.currentWindowId ?? 'window-right',
			isMobile: options.isMobile ?? false,
			composerAnchorSurfaceId:
				options.composerAnchorSurfaceId === undefined ? surfaceA : options.composerAnchorSurfaceId,
		});
	}

	it('returns the anchor window id when desktop currentWindowId has active chat B while distinct live presented chat A is anchored', () => {
		expect(pendingFocus(splitSnapshot())).toBe('window-main');
	});

	it('returns null once anchor moves to B or when anchor is null or chat surfaces match', () => {
		expect(pendingFocus(splitSnapshot(), { composerAnchorSurfaceId: surfaceB })).toBeNull();
		expect(pendingFocus(splitSnapshot(), { composerAnchorSurfaceId: null })).toBeNull();
	});

	it('returns null when anchor is hidden behind non-chat tab in Window A or hidden by fullscreen on Window B', () => {
		expect(pendingFocus(splitSnapshot(files.id))).toBeNull();
		expect(pendingFocus(splitSnapshot(surfaceA, surfaceB, 'window-right'))).toBeNull();
	});

	it('returns null on mobile or when currentWindowId active surface is singleton or workflow-run', () => {
		expect(pendingFocus(splitSnapshot(), { isMobile: true })).toBeNull();
		expect(pendingFocus(splitSnapshot(), { currentWindowId: 'window-main' })).toBeNull();
		expect(pendingFocus(splitSnapshot(surfaceA, files.id))).toBeNull();
		expect(pendingFocus(splitSnapshot(surfaceA, run.id))).toBeNull();
	});

	it('keeps focusedConversationTarget pure for active currentWindowId or mobile surface', () => {
		const snapshot = splitSnapshot();
		expect(
			focusedConversationTarget({
				snapshot,
				currentWindowId: 'window-right',
				isMobile: false,
				hasChat: () => true,
			}),
		).toEqual({ kind: 'chat', chatId: 'chat-b' });
	});
});
