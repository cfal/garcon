import { renderRouterWithRawMessages } from './conversation-events-fixture';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { createStores } from './router-stores';
import { BashToolUseMessage, PermissionRequestMessage } from '$shared/chat-types';
import type { LocalNoticeType } from '$lib/chat/transcript/local-notice.js';
import { getChatSnapshot } from '$lib/api/chats.js';
import type { ChatSnapshotResponse } from '$shared/chat-snapshot';
import { TS, executionControl, rawMessage, transientFeed, chatSnapshot } from './router-fixtures';

vi.mock('$lib/api/chats.js', async (importOriginal) => ({
	...(await importOriginal<typeof import('$lib/api/chats.js')>()),
	getChatSnapshot: vi.fn(),
}));

function liveRow() {
	return {
		type: 'chat-messages', chatId: 'chat-a', transcriptViewId: 'generation-current',
		firstOrdinal: 1, lastOrdinal: 1, resendCandidates: [],
		messages: [rawMessage(1, { type: 'assistant-message', timestamp: TS, content: 'live' })],
	};
}

describe('event router integration', () => {
	afterEach(() => {
		vi.mocked(getChatSnapshot).mockReset();
	});

	it.each(['working', 'complete', 'error', 'pending-user-action', null] as const)(
		'updates a background chat activity status to %s through dispatcher + handler',
		(activityStatus) => {
			const stores = createStores();
			const activeOrderAt = activityStatus === 'working' ? TS : undefined;
			renderRouterWithRawMessages(
				[{ type: 'chat-activity-updated', chatId: 'chat-b', activityStatus, activeOrderAt }],
				stores,
			);
			expect(stores.sessions.patchChat).toHaveBeenCalledExactlyOnceWith('chat-b', {
				activityStatus,
				activeOrderAt,
			});
		},
	);

	it('drops malformed chat activity events without patching the sidebar', () => {
		const stores = createStores();
		const diagnostic = vi.spyOn(console, 'error').mockImplementation(() => {});
		try {
			renderRouterWithRawMessages(
				[{ type: 'chat-activity-updated', chatId: 'chat-b', activityStatus: 'unknown' }],
				stores,
			);
			expect(stores.sessions.patchChat).not.toHaveBeenCalled();
		} finally {
			diagnostic.mockRestore();
		}
	});

	it.each([
		['archive-toggled', 'chat-b'],
		['execution-settings-updated', 'chat-b'],
		['parent-updated', 'chat-b'],
		['metadata-repaired', null],
	])(
		'routes %s globally through dispatcher + handler', (reason, chatId) => {
		const stores = createStores();
		renderRouterWithRawMessages(
			[{ type: 'chat-list-refresh-requested', reason, chatId }],
			stores,
		);

		expect(stores.sessions.quietRefreshChats).toHaveBeenCalledTimes(1);
	});

	it.each(['local', 'external'])('refreshes known chat capabilities after a %s native session is created', (source) => {
		const stores = createStores();
		const chatId = source === 'local' ? 'chat-a' : 'chat-b';
		renderRouterWithRawMessages([{ type: 'chat-session-created', chatId }], stores);

		expect(stores.sessions.quietRefreshChats).toHaveBeenCalledTimes(1);
	});

	it('clears workspace Chat presentations when a chat is deleted remotely', () => {
		const stores = createStores();
		renderRouterWithRawMessages([{ type: 'chat-session-deleted', chatId: 'chat-a' }], stores);

		expect(stores.clearDeletedChat).toHaveBeenCalledWith('chat-a');
		expect(stores.sessions.applyServerDeletion).toHaveBeenCalledWith('chat-a');
		expect(stores.sessions.quietRefreshChats).toHaveBeenCalledOnce();
	});

	it('routes ws-fault through dispatcher + handler without a chat ID', () => {
		const defaults = createStores();
		const stores = createStores({
			lifecycle: {
				...defaults.lifecycle,
				currentChatId: null,
			},
			sessions: {
				...defaults.sessions,
				selectedChat: null, selectedChatId: null,
			},
		});

		renderRouterWithRawMessages([{ type: 'ws-fault', error: 'socket failed' }], stores);

		expect(stores.chatState.appendLocalNotice).toHaveBeenCalledWith('error', 'socket failed');
	});

	it('routes operational notices by their own chat identity', () => {
		const stores = createStores();

		renderRouterWithRawMessages(
			[
				{
					type: 'chat-operational-notice',
					chatId: 'chat-a',
					noticeType: 'warning',
					content: 'active chat warning',
					timestamp: TS,
				},
				{
					type: 'chat-operational-notice',
					chatId: 'chat-background',
					noticeType: 'warning',
					content: 'server fallback',
					timestamp: TS,
					detail: { type: 'carryover-compaction-started' },
				},
				{
					type: 'chat-operational-notice',
					chatId: 'chat-native-drift',
					noticeType: 'warning',
					content: 'server fallback',
					timestamp: TS,
					detail: { type: 'native-transcript-drift' },
				},
				{
					type: 'chat-operational-notice',
					chatId: 'chat-missing-project',
					noticeType: 'warning',
					content: 'server fallback',
					timestamp: TS,
					detail: {
						type: 'project-unavailable',
						projectPath: '/workspace/missing',
						reason: 'not-found',
					},
				},
			],
			stores,
		);

		expect(stores.panels.appendServerNotice).toHaveBeenNthCalledWith(
			1,
			'chat-a',
			'warning',
			'active chat warning',
		);
		expect(stores.panels.appendServerNotice).toHaveBeenNthCalledWith(
			2,
			'chat-background',
			'warning',
			'Compacting earlier chat history. This could take a while depending on the agent and model.',
		);
		expect(stores.panels.appendServerNotice).toHaveBeenNthCalledWith(
			3,
			'chat-native-drift',
			'warning',
			'The transcript may have changed outside Garcon. Consider reloading from native history.',
		);
		expect(stores.panels.appendServerNotice).toHaveBeenNthCalledWith(
			4,
			'chat-missing-project',
			'warning',
			'Project folder not found: /workspace/missing',
		);
		expect(stores.panels.appendLocalNotice).not.toHaveBeenCalled();
	});

	it('patches project path updates from raw payloads', () => {
		const stores = createStores();
		renderRouterWithRawMessages(
			[
				{
					type: 'chat-project-path-updated',
					chatId: 'chat-b',
					projectPath: '/workspace/worktree',
					effectiveProjectKey: '/workspace/worktree',
					previousProjectPath: '/workspace/repo',
				},
			],
			stores,
		);

		expect(stores.sessions.patchChat).toHaveBeenCalledWith('chat-b', {
			projectPath: '/workspace/worktree',
		});
	});

	it('applies selected chat messages and patches the sidebar preview', () => {
		const stores = createStores();
		renderRouterWithRawMessages(
			[
				{
					type: 'chat-messages',
					chatId: 'chat-a',
					transcriptViewId: 'generation-current',
					firstOrdinal: 2,
					lastOrdinal: 2,
					resendCandidates: [],
					clientRequestId: 'req-1',
					upstreamRequestId: 'cursor-req-1',
					messages: [
						rawMessage(2, {
							type: 'assistant-message',
							timestamp: TS,
							content: 'hi\nthere',
						}),
					],
				},
			],
			stores,
		);

		expect(stores.sessions.applyProcessingEvent).not.toHaveBeenCalled();
		expect(stores.panels.applyCommittedBatch).toHaveBeenCalledWith({
			chatId: 'chat-a', transcriptViewId: 'generation-current', messages: expect.arrayContaining([expect.objectContaining({ ordinal: 2 })]),
			firstOrdinal: 2, lastOrdinal: 2, resendCandidates: [], noticeRevision: 0,
		});
		expect(stores.sessions.patchPreview).toHaveBeenCalledWith('chat-a', 'hi', TS);
	});

	it('advances activity and read receipts for thinking without replacing the preview', () => {
		const newestTimestamp = '2026-05-14T00:00:02.000Z';
		const stores = createStores();
		renderRouterWithRawMessages(
			[
				{
					type: 'chat-messages',
					chatId: 'chat-a',
					transcriptViewId: 'generation-current',
					firstOrdinal: 2,
					lastOrdinal: 3,
					resendCandidates: [],
					clientRequestId: 'req-thinking',
					upstreamRequestId: 'cursor-thinking',
					messages: [
						rawMessage(2, {
							type: 'thinking-message',
							timestamp: newestTimestamp,
							content: 'newer activity',
						}),
						rawMessage(3, {
							type: 'thinking-message',
							timestamp: TS,
							content: 'later ordinal with older timestamp',
						}),
					],
				},
			],
			stores,
		);

		expect(stores.sessions.patchPreview).not.toHaveBeenCalled();
		expect(stores.sessions.patchActivity).toHaveBeenCalledWith('chat-a', newestTimestamp);
		expect(stores.readReceiptOutbox.enqueue).toHaveBeenCalledWith('chat-a', newestTimestamp);
	});

	it('keeps background plan and permission batches isolated from selected-chat ports', () => {
		const stores = createStores();

		renderRouterWithRawMessages(
			[
				{
					type: 'chat-messages',
					chatId: 'chat-b',
					transcriptViewId: 'generation-b',
					firstOrdinal: 1,
					lastOrdinal: 2,
					resendCandidates: [],
					clientRequestId: 'req-background',
					upstreamRequestId: 'cursor-background',
					messages: [
						rawMessage(1, {
							type: 'enter-plan-mode-tool-use',
							timestamp: TS,
							toolId: 'plan-background',
						}),
						rawMessage(2, {
							type: 'permission-request',
							timestamp: TS,
							permissionOccurrenceId: 'permission-background',
							requestedTool: {
								type: 'bash-tool-use',
								timestamp: TS,
								toolId: 'tool-background',
								command: 'true',
							},
						}),
					],
				},
			],
			stores,
		);

		expect(stores.agentState.permissionMode).toBe('default');
		expect(stores.sessions.patchChat).toHaveBeenCalledWith('chat-b', { permissionMode: 'plan' });
		expect(stores.conversationUi.pendingPermissionsFor('chat-b')).toHaveLength(1);
		expect(stores.conversationUi.pendingPermissionsFor('chat-a')).toHaveLength(0);
		expect(stores.conversationUi.previousPermissionModeFor('chat-b')).toBe('default');
		expect(stores.conversationUi.previousPermissionModeFor('chat-a')).toBeNull();
	});

	it('leaves processing events to the synchronous WebSocket reconciler', () => {
		const stores = createStores();
		renderRouterWithRawMessages(
			[{ type: 'chat-processing-updated', chatId: 'chat-a', phase: null }],
			stores,
		);

		expect(stores.lifecycles.clearTurnStatus).not.toHaveBeenCalled();
		expect(stores.sessions.applyProcessingEvent).not.toHaveBeenCalled();
	});

	it('reloads when a single panel needs recovery after an applied batch', () => {
		const stores = createStores();
		stores.panels.applyCommittedBatch = () => ({ kind: 'applied', localRecoverySurfaceIds: ['chat-view:window-left'] });
		renderRouterWithRawMessages([liveRow()], stores).unmount();
		expect(stores.panels.loadChatSnapshot).toHaveBeenCalledWith('chat-a');
	});

	it('commits waiting rows before a socket fault notice', () => {
		const stores = createStores();
		renderRouterWithRawMessages([liveRow(), { type: 'ws-fault', error: 'fault' }], stores).unmount();
		expect(vi.mocked(stores.panels.applyCommittedBatch)).toHaveBeenCalledBefore(vi.mocked(stores.panels.appendLocalNotice));
	});

	it('reloads the selected chat when live messages expose a seq gap', () => {
		const defaults = createStores();
		const stores = createStores({
			panels: {
				...defaults.panels,
				applyCommittedBatch: vi.fn(() => ({ kind: 'chat-recovery-required' as const, outcome: { status: 'missing-base' as const } })),
			},
		});

		renderRouterWithRawMessages(
			[
				{
					type: 'chat-messages',
					chatId: 'chat-a',
					transcriptViewId: 'generation-current',
					firstOrdinal: 3,
					lastOrdinal: 3,
					resendCandidates: [],
					messages: [
						rawMessage(3, {
							type: 'assistant-message',
							timestamp: TS,
							content: 'later',
						}),
					],
				},
			],
			stores,
		);

		expect(stores.panels.applyCommittedBatch).toHaveBeenCalledWith({
			chatId: 'chat-a', transcriptViewId: 'generation-current', messages: expect.arrayContaining([expect.objectContaining({ ordinal: 3 })]),
			firstOrdinal: 3, lastOrdinal: 3, resendCandidates: [], noticeRevision: 0,
		});
		expect(stores.panels.loadChatSnapshot).toHaveBeenCalledWith('chat-a');
	});

	it('patches sidebar previews and applies background transcript batches', () => {
		const stores = createStores();
		renderRouterWithRawMessages(
			[
				{
					type: 'chat-messages',
					chatId: 'chat-b',
					transcriptViewId: 'generation-b',
					firstOrdinal: 1,
					lastOrdinal: 1,
					resendCandidates: [],
					messages: [
						rawMessage(1, {
							type: 'assistant-message',
							timestamp: TS,
							content: 'background',
						}),
					],
				},
			],
			stores,
		);

		expect(stores.sessions.patchPreview).toHaveBeenCalledWith('chat-b', 'background', TS);
		expect(stores.panels.applyCommittedBatch).toHaveBeenCalledWith({
			chatId: 'chat-b', transcriptViewId: 'generation-b', messages: expect.arrayContaining([expect.objectContaining({ ordinal: 1 })]),
			firstOrdinal: 1, lastOrdinal: 1, resendCandidates: [], noticeRevision: 0,
		});
	});

	it('does not let a retained old-socket control demote the confirmed instance', () => {
		const stores = createStores();
		const warn = vi.spyOn(console, 'warn').mockImplementation(() => undefined);
		const current = executionControl('server-b', 1, 'current');
		stores.conversationUi.confirmExecutionControlSocketInstance('server-b');
		stores.conversationUi.setExecutionControlFromLiveUpdate('chat-a', current);

		renderRouterWithRawMessages(
			[
				{
					type: 'chat-execution-control-updated',
					chatId: 'chat-a',
					control: executionControl('server-a', 99, 'retained-old-socket'),
				},
			],
			stores,
		);

		expect(stores.conversationUi.getExecutionControl('chat-a')).toEqual(current);
		expect(warn).toHaveBeenCalledWith(
			'[ConversationUiState] Rejected execution control instance',
			expect.objectContaining({
				reason: 'confirmed-socket-mismatch',
				incomingInstanceId: 'server-a',
			}),
		);
		warn.mockRestore();
	});

	it('applies rendered background panels through the same transcript path', () => {
		const defaults = createStores();
		const stores = createStores({
			panels: {
				...defaults.panels,
				panelsForChat: id => id === 'chat-b' ? [{}] : [],
			},
		});

		renderRouterWithRawMessages(
			[
				{
					type: 'chat-messages',
					chatId: 'chat-b',
					transcriptViewId: 'generation-b',
					firstOrdinal: 1,
					lastOrdinal: 1,
					resendCandidates: [],
					messages: [
						rawMessage(1, {
							type: 'assistant-message',
							timestamp: TS,
							content: 'visible split',
						}),
					],
				},
			],
			stores,
		);

		expect(stores.panels.applyCommittedBatch).toHaveBeenCalledWith({
			chatId: 'chat-b', transcriptViewId: 'generation-b', messages: expect.arrayContaining([expect.objectContaining({ ordinal: 1 })]),
			firstOrdinal: 1, lastOrdinal: 1, resendCandidates: [], noticeRevision: 0,
		});
	});

	it('reloads a background transcript when live application detects a gap', () => {
		const defaults = createStores();
		const stores = createStores({
			panels: {
				...defaults.panels,
				applyCommittedBatch: vi.fn(() => ({ kind: 'chat-recovery-required' as const, outcome: { status: 'missing-base' as const } })),
			},
		});

		renderRouterWithRawMessages(
			[
				{
					type: 'chat-messages',
					chatId: 'chat-b',
					transcriptViewId: 'generation-b',
					firstOrdinal: 3,
					lastOrdinal: 3,
					resendCandidates: [],
					messages: [
						rawMessage(3, {
							type: 'assistant-message',
							timestamp: TS,
							content: 'gap',
						}),
					],
				},
			],
			stores,
		);

		expect(stores.panels.loadChatSnapshot).toHaveBeenCalledWith('chat-b');
	});

	it('flushes queued messages before handling selected transcript-view replacement', () => {
		const calls: string[] = [];
		const defaults = createStores();
		const stores = createStores({
			panels: {
				...defaults.panels,
				transcriptCache: { readAppliedCursor: () => ({ transcriptViewId: 'generation-old', lastOrdinal: 1, stale: false }) },
				applyCommittedBatch: vi.fn(() => {
					calls.push('apply');
					return { kind: 'applied' as const, localRecoverySurfaceIds: [] };
				}),
				loadChatSnapshot: vi.fn(async () => {
					calls.push('reload');
					return true;
				}),
			},
		});

		renderRouterWithRawMessages(
			[
				{
					type: 'chat-messages',
					chatId: 'chat-a',
					transcriptViewId: 'generation-old',
					firstOrdinal: 2,
					lastOrdinal: 2,
					resendCandidates: [],
					messages: [
						rawMessage(2, {
							type: 'assistant-message',
							timestamp: TS,
							content: 'streamed',
						}),
					],
				},
				{
					type: 'chat-transcript-replaced',
					chatId: 'chat-a',
					previousTranscriptViewId: 'generation-old',
					transcriptViewId: 'generation-new',
					lastOrdinal: 0,
				},
			],
			stores,
		);

		expect(calls).toEqual(['apply', 'reload']);
		expect(stores.panels.loadChatSnapshot).toHaveBeenCalledWith('chat-a');
		expect(stores.panels.handleViewReplacement).toHaveBeenCalledWith('chat-a');
	});

	it('marks background transcripts stale on transcript replacement', () => {
		const stores = createStores();
		renderRouterWithRawMessages(
			[
				{
					type: 'chat-transcript-replaced',
					chatId: 'chat-b',
					previousTranscriptViewId: 'generation-old',
					transcriptViewId: 'generation-new',
					lastOrdinal: 2,
				},
			],
			stores,
		);

		expect(stores.panels.handleViewReplacement).toHaveBeenCalledWith('chat-b');
	});

	it('reloads rendered background panels on transcript replacement', () => {
		const defaults = createStores();
		const stores = createStores({
			panels: {
				...defaults.panels,
				panelsForChat: id => id === 'chat-b' ? [{}] : [],
				handleViewReplacement: vi.fn(),
			},
		});

		renderRouterWithRawMessages(
			[
				{
					type: 'chat-transcript-replaced',
					chatId: 'chat-b',
					previousTranscriptViewId: 'generation-old',
					transcriptViewId: 'generation-new',
					lastOrdinal: 2,
				},
			],
			stores,
		);

		expect(stores.panels.handleViewReplacement).toHaveBeenCalledWith('chat-b');
		expect(stores.panels.loadChatSnapshot).toHaveBeenCalledWith('chat-b');
		expect(stores.chatState.discardChat).toHaveBeenCalledOnce();
	});

	it('refreshes an unfamiliar transient view when its replacement broadcast was missed', async () => {
		const stores = createStores();
		stores.conversationUi.setTransientFeedFromSnapshot(transientFeed('generation-old'));
		const snapshot = chatSnapshot('generation-new');
		vi.mocked(getChatSnapshot).mockResolvedValue(snapshot);
		renderRouterWithRawMessages([{
			type: 'chat-transient-feed-mutation', ...transientFeed('generation-new', 2),
			mutation: { kind: 'clear-run', runId: 'run' },
		}], stores);
		await vi.waitFor(() => expect(stores.conversationUi.getTransientFeed('chat-a')).toEqual(snapshot.transientFeed));
		expect(getChatSnapshot).toHaveBeenCalledOnce();
	});

	it.each([
		{ previous: undefined, requested: 'generation-current' },
		{ previous: 'generation-old', requested: 'generation-current' },
		{ previous: undefined, requested: 'generation-old' },
		{ previous: 'generation-old', requested: 'generation-old' },
	])('applies newer concurrent snapshots (previous: $previous, requested: $requested)', async ({ previous, requested }) => {
		const stores = createStores();
		stores.conversationUi.activateTransientFeed('chat-a');
		if (previous) stores.conversationUi.setTransientFeedFromSnapshot(transientFeed(previous));
		const older = Promise.withResolvers<ChatSnapshotResponse>();
		const newer = Promise.withResolvers<ChatSnapshotResponse>();
		const first = chatSnapshot('generation-current');
		first.transientFeed = transientFeed('generation-current', 2);
		const permission = {
			permissionOccurrenceId: 'permission-current', runId: 'run', displayOrder: 1,
			transcript: { transcriptViewId: 'generation-current', afterOrdinal: 1 },
			message: new PermissionRequestMessage(TS, 'permission-current', new BashToolUseMessage(TS, 'tool', 'pwd')),
		};
		const second = { ...first, transientFeed: { ...first.transientFeed, transientRevision: 3, rows: [permission] } };
		vi.mocked(getChatSnapshot).mockReturnValueOnce(older.promise).mockReturnValueOnce(newer.promise);
		renderRouterWithRawMessages([2, 3].map(transientRevision => ({
			type: 'chat-transient-feed-mutation', ...transientFeed(requested, transientRevision),
			mutation: { kind: 'clear-run', runId: 'run' },
		})), stores);
		try {
			await vi.waitFor(() => expect(getChatSnapshot).toHaveBeenCalledTimes(2));
			older.resolve(first);
			await vi.waitFor(() => expect(stores.conversationUi.getTransientFeed('chat-a')).toEqual(first.transientFeed));
			newer.resolve(second);
			await newer.promise;
			await Promise.resolve();
			expect(stores.conversationUi.getTransientFeed('chat-a')).toEqual(second.transientFeed);
			expect(stores.conversationUi.pendingPermissionRequests.map(request => request.permissionOccurrenceId)).toEqual(['permission-current']);
		} finally {
			older.resolve(first);
			newer.resolve(second);
		}
	});

	it('does not restore a stale transient snapshot after transcript replacement', async () => {
		let resolveSnapshot!: (snapshot: ChatSnapshotResponse) => void;
		const pendingSnapshot = new Promise<ChatSnapshotResponse>((resolve) => {
			resolveSnapshot = resolve;
		});
		vi.mocked(getChatSnapshot).mockReturnValue(pendingSnapshot);
		const stores = createStores();
		expect(
			stores.conversationUi.setTransientFeedFromSnapshot(transientFeed('generation-old')),
		).toMatchObject({ kind: 'applied' });

		renderRouterWithRawMessages(
			[
				{
					type: 'chat-transient-feed-mutation',
					...transientFeed('generation-old', 2),
					mutation: { kind: 'clear-run', runId: 'run-old' },
				},
				{
					type: 'chat-transcript-replaced',
					chatId: 'chat-a',
					previousTranscriptViewId: 'generation-old',
					transcriptViewId: 'generation-new',
					lastOrdinal: 0,
				},
			],
			stores,
		);

		await vi.waitFor(() => expect(getChatSnapshot).toHaveBeenCalledWith('chat-a', 1));
		expect(stores.conversationUi.getTransientFeed('chat-a')).toBeNull();

		resolveSnapshot(chatSnapshot('generation-old'));
		await pendingSnapshot;
		await Promise.resolve();

		expect(stores.conversationUi.getTransientFeed('chat-a')).toBeNull();
		expect(stores.panels.loadChatSnapshot).toHaveBeenCalledOnce();
		expect(stores.panels.loadChatSnapshot).toHaveBeenCalledWith('chat-a');
	});

	it('does not restore a delayed transient snapshot from an unseen intermediate server instance', async () => {
		let resolveSnapshot!: (snapshot: ChatSnapshotResponse) => void;
		const pendingSnapshot = new Promise<ChatSnapshotResponse>((resolve) => {
			resolveSnapshot = resolve;
		});
		vi.mocked(getChatSnapshot).mockReturnValue(pendingSnapshot);
		const stores = createStores();
		const applySnapshot = vi.spyOn(stores.conversationUi, 'setTransientFeedFromSnapshot');
		expect(
			stores.conversationUi.setTransientFeedFromSnapshot({
				...transientFeed('generation-current'),
				serverInstanceId: 'server-old',
			}),
		).toMatchObject({ kind: 'applied' });

		renderRouterWithRawMessages(
			[
				{
					type: 'chat-transient-feed-mutation',
					...transientFeed('generation-current', 2),
					serverInstanceId: 'server-old',
					mutation: { kind: 'clear-run', runId: 'run-old' },
				},
			],
			stores,
		);

		await vi.waitFor(() => expect(getChatSnapshot).toHaveBeenCalledWith('chat-a', 1));
		expect(
			stores.conversationUi.setTransientFeedFromSnapshot({
				...transientFeed('generation-current'),
				serverInstanceId: 'server-new',
			}),
		).toMatchObject({ kind: 'applied' });

		resolveSnapshot({
			...chatSnapshot('generation-current'),
			transientFeed: {
				...transientFeed('generation-current', 2),
				serverInstanceId: 'server-intermediate',
			},
		});
		await pendingSnapshot;
		await Promise.resolve();
		expect(applySnapshot).toHaveBeenCalledTimes(2);

		expect(stores.conversationUi.getTransientFeed('chat-a')).toMatchObject({
			serverInstanceId: 'server-new',
			transcriptViewId: 'generation-current',
			transientRevision: 0,
		});
	});

	it('preserves streamed output order before same-burst stop messages', () => {
		let currentRows: Array<{ noticeType?: LocalNoticeType; content: string }> = [];
		const defaults = createStores();
		const stores = createStores({
			panels: {
				...defaults.panels,
				applyCommittedBatch: ({ messages }) => {
					currentRows = [
						...currentRows,
						...messages.map((entry) => ({
							content: 'content' in entry.message ? String(entry.message.content) : '',
						})),
					];
					return { kind: 'applied' as const, localRecoverySurfaceIds: [] };
				},
				appendLocalNotice: (_id, noticeType, content) => {
					currentRows = [...currentRows, { noticeType, content }];
				},
			},
		});

		renderRouterWithRawMessages(
			[
				{
					type: 'chat-messages',
					chatId: 'chat-a',
					transcriptViewId: 'generation-current',
					firstOrdinal: 2,
					lastOrdinal: 2,
					resendCandidates: [],
					messages: [
						rawMessage(2, {
							type: 'assistant-message',
							timestamp: TS,
							content: 'streamed',
						}),
					],
				},
				{
					type: 'chat-session-stopped',
					chatId: 'chat-a',
					outcome: 'interrupt-requested',
					intent: 'stop',
				},
			],
			stores,
		);

		expect(currentRows).toEqual([
			{ content: 'streamed' },
			{ noticeType: 'warning', content: 'Chat interrupted by user.' },
		]);
	});

	it('does not flash an interruption notice before an interrupt-and-send input', () => {
		const stores = createStores();

		renderRouterWithRawMessages(
			[
				{
					type: 'chat-session-stopped',
					chatId: 'chat-a',
					outcome: 'interrupt-requested',
					intent: 'interrupt-and-send',
				},
			],
			stores,
		);

		expect(stores.panels.appendLocalNotice).not.toHaveBeenCalled();
	});

	it('leaves failed-stop feedback to the initiating request', () => {
		const stores = createStores();

		renderRouterWithRawMessages(
			[
				{
					type: 'chat-session-stopped',
					chatId: 'chat-a',
					outcome: 'failed',
					intent: 'interrupt-and-send',
				},
			],
			stores,
		);

		expect(stores.panels.appendLocalNotice).not.toHaveBeenCalled();
	});
});
