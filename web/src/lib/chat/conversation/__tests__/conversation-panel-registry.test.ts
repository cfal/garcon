import { beforeEach, describe, expect, it, vi } from 'vitest';
import { ChatDraftStore } from '$lib/chat/composer/chat-draft-store.svelte.js';
import { ComposerState } from '$lib/chat/composer/composer.svelte.js';
import { canonicalWorkspaceSnapshot } from '$lib/workspace/canonical-layout.js';
import { createPlacementHarness } from '$lib/workspace/__tests__/placement-test-harness.js';
import { WorkspaceTabMovementService } from '$lib/workspace/placement/workspace-tab-movement-service.js';
import { AssistantMessage, UserMessage } from '$shared/chat-types';
import type { ResendCandidate, TranscriptMessage, TranscriptPage } from '$shared/chat-view';
import { emptyChatExecutionControlState } from '$shared/chat-execution-control';
import * as chatsApi from '$lib/api/chats.js';
import type {
	ActiveTranscriptState,
	ChatLoadMessagesOptions,
} from '$lib/chat/transcript/active-transcript-state.svelte.js';
import {
	CHAT_TRANSCRIPT_CACHE_LIMIT,
	ChatTranscriptCache,
} from '$lib/chat/transcript/chat-transcript-cache.svelte.js';
import { ConversationTranscriptOverlayStore } from '$lib/chat/transcript/conversation-transcript-overlay-store.svelte.js';
import { ConversationLifecycleState } from '../conversation-lifecycle-state.svelte.js';
import { ConversationUiState } from '../conversation-ui-state.svelte.js';
import {
	ConversationPanelRegistry,
	type ConversationPanelDescriptor,
	type ConversationPanelSnapshotAdmission,
	type ConversationPanelPresentationPort,
} from '../conversation-panel-registry.svelte.js';
import { CurrentConversationPanelTranscript } from '../current-conversation-panel-transcript.js';
import { afterMicrotasks, abortablePendingRead } from '$lib/chat/transcript/__tests__/snapshot-test-helpers.js';
import {
	WORKSPACE_WINDOW_RESOURCE_CEILING,
	type ChatViewSurfaceId,
} from '$lib/workspace/surface-types.js';

function message(ordinal: number): TranscriptMessage {
	return {
		ordinal,
		message: new AssistantMessage('2026-08-30T00:00:00.000Z', `message-${ordinal}`),
	};
}

function candidate(ordinal: number): ResendCandidate {
	return { ordinal, content: `candidate-${ordinal}`, attachmentNames: [] };
}

function presentation(
	surfaceId: `chat-view:window-${string}`,
	chatId: string,
	snapshotAdmission: ConversationPanelSnapshotAdmission = 'admitted',
): ConversationPanelDescriptor {
	const windowId = surfaceId.slice('chat-view:'.length) as `window-${string}`;
	return { surfaceId, chatId, presentation: windowId, windowId, snapshotAdmission };
}

function fixture(
	options: {
		cache?: ChatTranscriptCache;
		maxHiddenEntries?: number;
		combineMessages?: boolean;
		loadTranscriptSnapshot?: (
			transcript: import('$lib/chat/transcript/active-transcript-state.svelte.js').ActiveTranscriptState,
			chatId: string,
			options: ChatLoadMessagesOptions,
		) => Promise<void>;
			getComposerAnchorSurfaceId?: () => ChatViewSurfaceId | null;
			getSelectedChatId?: () => string | null;
	} = {},
) {
	const cache = options.cache ?? new ChatTranscriptCache({
		limit: 100,
		maxHiddenEntries: options.maxHiddenEntries,
		persistenceDelayMs: 60_000,
	});
	const overlays = new ConversationTranscriptOverlayStore();
	const lifecycles = new Map<string, ConversationLifecycleState>();
	const lifecycle = {
		forChat(chatId: string) {
			const existing = lifecycles.get(chatId);
			if (existing) return existing;
			const created = new ConversationLifecycleState();
			created.setCurrentChatId(chatId);
			lifecycles.set(chatId, created);
			return created;
		},
		remove(chatId: string) {
			lifecycles.delete(chatId);
		},
	};
	const registry = new ConversationPanelRegistry({
		cache,
		overlays,
		lifecycle,
		getComposerAnchorSurfaceId: options.getComposerAnchorSurfaceId ?? (() => null),
		getSelectedChatId: options.getSelectedChatId ?? (() => null),
		combineMessages: options.combineMessages,
		loadTranscriptSnapshot: options.loadTranscriptSnapshot,
	});
	return { cache, overlays, lifecycles, registry };
}

function seed(cache: ChatTranscriptCache, chatId = 'chat-1'): void {
	cache.replace(chatId, 'view-1', [message(1)], 1, null);
}

interface ControlledSnapshotAttempt {
	readonly options: ChatLoadMessagesOptions;
	succeed(): void;
	fail(error: unknown): void;
}

function controlledSnapshotLoader(cache: ChatTranscriptCache) {
	const attempts: ControlledSnapshotAttempt[] = [];
	const loadTranscriptSnapshot = (
		transcript: ActiveTranscriptState,
		chatId: string,
		options: ChatLoadMessagesOptions,
	): Promise<void> => new Promise((resolve, reject) => {
		const signal = options.signal;
		if (!signal) {
			reject(new Error('Expected a per-attempt abort signal'));
			return;
		}
		let settled = false;
		const finish = (action: () => void) => {
			if (settled) return;
			settled = true;
			signal.removeEventListener('abort', aborted);
			action();
		};
		const aborted = () => finish(() => reject(signal.reason));
		const attempt: ControlledSnapshotAttempt = {
			options,
			succeed: () => finish(() => {
				seed(cache, chatId);
				transcript.installCachedSnapshot(chatId);
				resolve();
			}),
			fail: (error) => finish(() => reject(error)),
		};
		attempts.push(attempt);
		signal.addEventListener('abort', aborted, { once: true });
		if (signal.aborted) aborted();
	});
	return { attempts, loadTranscriptSnapshot };
}

function port(
	target: ConversationPanelPresentationPort['captureRestoreTarget'] extends () => infer T
		? T
		: never,
): ConversationPanelPresentationPort {
	return {
		getScrollContainer: () => null,
		getViewport: () => null,
		getQueueContainer: () => undefined,
		captureRestoreTarget: () => target,
		closeTransients: vi.fn(),
		prepareForHide: vi.fn(),
	};
}

function switchPanel(
	registry: ConversationPanelRegistry,
	chatId: string,
	surfaceId: `chat-view:window-${string}` = 'chat-view:window-left',
): void {
	const visible = [presentation(surfaceId, chatId)];
	registry.prepareForReconcile(visible);
	registry.reconcile(visible);
}

function mountAttachedPanel(
	cache: ChatTranscriptCache,
	registry: ConversationPanelRegistry,
	descriptor: ConversationPanelDescriptor,
) {
	seed(cache, descriptor.chatId);
	registry.reconcile([descriptor]);
	const panel = registry.panel(descriptor.surfaceId)!;
	panel.attachPresentation(port({ kind: 'end' }));
	return panel;
}

describe('ConversationPanelRegistry', () => {
	beforeEach(() => {
		localStorage.clear();
	});

	it('bounds retention to 25 visible and 25 hidden chat tails', () => {
		expect(WORKSPACE_WINDOW_RESOURCE_CEILING).toBe(25);
		expect(CHAT_TRANSCRIPT_CACHE_LIMIT).toBe(25);
	});

	it('[TLV5-TEST.06-WEB-UNIT-01] matches a seeded address model across transcript updates and chat switches', async () => {
		const { cache, registry } = fixture();
		const surface = 'chat-view:window-left';
		const chatIds = ['model-left', 'model-right'] as const;
		const model = new Map(chatIds.map((chatId) => [chatId, { view: `${chatId}-initial`, first: 1, last: 3 }]));
		const api = vi.spyOn(chatsApi, 'getChatMessages').mockImplementation(async request => {
			throw new Error(`Unexpected history read: ${JSON.stringify(request)}`);
		});
		let random = 0x1ed6e5;
		const draw = (size: number) => {
			random = (Math.imul(random, 1664525) + 1013904223) >>> 0;
			return Math.floor(random / 0x100000000 * size);
		};
		const rows = (view: string, first: number, last: number): TranscriptMessage[] =>
			Array.from({ length: last - first + 1 }, (_, index) => first + index)
				.filter(ordinal => ordinal % 4 !== 0)
				.map(ordinal => ({
					ordinal,
					message: new AssistantMessage('2026-08-30T00:00:00.000Z', view),
				}));
		const page = (view: string, first: number, last: number, head = last): TranscriptPage => {
			const messages = rows(view, first, last);
			return {
				transcriptViewId: view, messages, lastOrdinal: head,
				pageOldestOrdinal: messages[0]?.ordinal ?? 0, pageNewestOrdinal: last,
				nextBeforeOrdinal: first === 1 ? null : first, hasMore: first !== 1,
			};
		};
		const serve = (chatId: string, response: TranscriptPage) => {
			api.mockImplementationOnce(async request => ({
				chatId, limit: request.limit ?? 50, historyState: { kind: 'complete' }, resendCandidates: [],
				...response,
			}));
		};
		const batch = (chatId: string, view: string, firstOrdinal: number, lastOrdinal: number) => ({
			chatId, transcriptViewId: view, firstOrdinal, lastOrdinal,
			messages: rows(view, firstOrdinal, lastOrdinal), noticeRevision: 0, resendCandidates: [],
		});
		const assertModel = (visible: typeof chatIds[number], step: string) => {
			for (const [chatId, { view, first, last }] of model) {
				const expected = rows(view, first, last);
				const before = first === 1 ? null : first;
				expect(cache.get(chatId), `${step}: cache ${chatId}`).toMatchObject({
					chatId, transcriptViewId: view, messages: expected, lastOrdinal: last,
					nextBeforeOrdinal: before, stale: false,
				});
				if (chatId !== visible) continue;
				const panel = registry.panel(surface);
				expect(panel?.chatId, step).toBe(chatId);
				expect(panel?.transcript, step).toMatchObject({
					transcriptViewId: view, entries: expected, loadedThroughOrdinal: last, nextBeforeOrdinal: before,
				});
			}
		};

		try {
			for (const [chatId, { view, first, last }] of model) {
				serve(chatId, page(view, first, last));
				switchPanel(registry, chatId, surface);
				expect(await registry.loadChatSnapshot(chatId)).toBe(true);
			}
			for (let round = 0; round < 16; round++) {
				const chatId = chatIds[draw(chatIds.length)]!;
				const peer = chatId === chatIds[0] ? chatIds[1] : chatIds[0];
				const current = model.get(chatId)!;
				switchPanel(registry, chatId, surface);
				assertModel(chatId, `round ${round}: switch`);

				const oldView = current.view;
				const retiredReplay = registry.beginReconnectReplay(chatId, oldView);
				const retiredPage = batch(chatId, oldView, current.last + 1, current.last + 1);
				const installReload = registry.captureNativeReload(chatId);
				current.view = `${chatId}-reload-${round}`;
				current.first = 2 + draw(3);
				current.last = current.first + 2 + draw(4);
				installReload(page(current.view, current.first, current.last));
				expect(registry.applyReconnectReplayPage(retiredReplay, chatId, retiredPage)).toBe('stale');
				assertModel(chatId, `round ${round}: Reload`);

				const append = batch(chatId, current.view, current.last + 1, current.last + 1 + draw(3));
				for (const delivery of [append, append]) {
					expect(registry.applyCommittedBatch(delivery).kind).toBe('applied');
				}
				current.last = append.lastOrdinal;
				assertModel(chatId, `round ${round}: duplicate live append`);

				serve(chatId, page(current.view, 1, current.first - 1, current.last));
				expect(await registry.panel(surface)!.transcript.loadEarlierPage(chatId)).toBe('loaded');
				expect(api).toHaveBeenLastCalledWith(expect.objectContaining({
					chatId, transcriptViewId: current.view, beforeOrdinal: current.first,
				}));
				current.first = 1;
				assertModel(chatId, `round ${round}: earlier page`);

				const token = registry.beginReconnectReplay(chatId, current.view);
				const replay = batch(chatId, current.view, current.last + 1, current.last + 1 + draw(3));
				const live = batch(chatId, current.view, replay.lastOrdinal + 1, replay.lastOrdinal + 1);
				expect(registry.applyCommittedBatch(live).kind).toBe('applied');
				switchPanel(registry, peer, surface);
				assertModel(peer, `round ${round}: buffered live batch`);
				expect(registry.applyReconnectReplayPage(token, chatId, replay)).toBe('applied');
				current.last = replay.lastOrdinal;
				assertModel(peer, `round ${round}: replay page`);
				expect(registry.finishReconnectReplay(token, chatId)).toBe('applied');
				current.last = live.lastOrdinal;
				switchPanel(registry, chatId, surface);
				assertModel(chatId, `round ${round}: replay finished`);

				serve(chatId, page(current.view, 1, current.last + 1));
				expect(await registry.loadChatSnapshot(chatId)).toBe(true);
				current.last++;
				assertModel(chatId, `round ${round}: snapshot`);
			}
			expect(api).toHaveBeenCalledTimes(chatIds.length + 16 * 2);
		} finally {
			registry.destroy();
			cache.flush();
			api.mockRestore();
		}
	});

	it('[TLV5-TEST.07-WEB-UNIT-01] repeatedly retires active and parked browser transcript resources', () => {
		vi.useFakeTimers();
		const baselineTimers = vi.getTimerCount();
		const { cache, registry } = fixture({ combineMessages: true });
		const surfaceId = 'chat-view:window-left';
		const peer = 'live-peer';
		try {
			seed(cache, peer);
			switchPanel(registry, peer);
			cache.flush();
			const peerTranscript = registry.panel(surfaceId)?.transcript;
			expect(peerTranscript).toBeDefined();
			const peerCursor = cache.readAppliedCursor(peer);
			for (let round = 0; round < 16; round += 1) {
				const chatId = `retired-${round}`;
				seed(cache, chatId);
				switchPanel(registry, chatId);
				const snapshot = cache.trackSnapshotRead(chatId);
				const replay = cache.trackReplayValidation(chatId);
				expect(snapshot.isCurrent()).toBe(true);
				expect(replay.isCurrent()).toBe(true);
				expect(vi.getTimerCount()).toBeGreaterThan(baselineTimers);
				if (round % 2 === 0) {
					switchPanel(registry, peer);
					expect(registry.hasInactiveWindow(chatId)).toBe(true);
				} else {
					expect(registry.panel(surfaceId)?.chatId).toBe(chatId);
				}

				registry.removeChat(chatId);
				expect(snapshot.isCurrent()).toBe(false);
				expect(replay.isCurrent()).toBe(false);
				snapshot.release();
				replay.release();
				expect(registry.hasInactiveWindow(chatId)).toBe(false);
				expect(registry.panel(surfaceId)?.chatId).not.toBe(chatId);
				cache.flush();
				expect(cache.get(chatId)).toBeNull();
				expect(cache.hydrate(chatId)).toBeNull();
				expect(cache.listCursors().map(cursor => cursor.chatId)).toEqual([peer]);
				expect(vi.getTimerCount()).toBe(baselineTimers);
				switchPanel(registry, peer);
				expect(registry.panel(surfaceId)?.transcript).toBe(peerTranscript);
				expect(cache.readAppliedCursor(peer)).toEqual(peerCursor);
			}
		} finally {
			registry.destroy();
			cache.flush();
			vi.useRealTimers();
		}
	});

	it.each([false, true])('retains attached fullscreen chats without parking them (combined: %s)', async (retainInactive) => {
		const loadTranscriptSnapshot = vi.fn();
		const { cache, registry } = fixture({ combineMessages: retainInactive, loadTranscriptSnapshot });
		const left = presentation('chat-view:window-left', 'left');
		const right = presentation('chat-view:window-right', 'right');
		seed(cache, 'left');
		seed(cache, 'right');
		registry.reconcile([left, right]);
		const original = registry.panel(right.surfaceId)!;
		const view = port({ kind: 'end' });
		original.attachPresentation(view);
		registry.prepareForReconcile([left]);
		registry.reconcile([left], [right]);
		expect(registry.panel(right.surfaceId)).toBe(original);
		expect(registry.visibleChatIds()).toEqual(['left']);
		expect(registry.hasInactiveWindow('right')).toBe(false);
		expect(original.isPresentationVisible).toBe(false);
		expect(view.closeTransients).toHaveBeenCalled();
		expect(await registry.loadChatSnapshot('right')).toBe(false);
		expect(loadTranscriptSnapshot).not.toHaveBeenCalled();
		registry.reconcile([left], [right]);
		expect(registry.panel(right.surfaceId)).toBe(original);
		expect(view.prepareForHide).toHaveBeenCalledOnce();
		for (const ordinal of [2, 3]) {
			expect(registry.applyCommittedBatch({ chatId: 'right', transcriptViewId: 'view-1',
				firstOrdinal: ordinal, lastOrdinal: ordinal, messages: [message(ordinal)],
				resendCandidates: [], noticeRevision: 0,
			})).toEqual({ kind: 'applied', localRecoverySurfaceIds: [] });
		}
		registry.reconcile([left, right]);
		expect(registry.panel(right.surfaceId)).toBe(original);
		expect(original.isPresentationVisible).toBe(true);
		expect(original.transcript.entries).toEqual([message(1), message(2), message(3)]);
		expect(loadTranscriptSnapshot).not.toHaveBeenCalled();
		registry.destroy();
		cache.flush();
	});

	it('never creates a hidden panel or retains an unattached panel', () => {
		const { cache, registry } = fixture();
		const hidden = presentation('chat-view:window-hidden', 'hidden');
		seed(cache, 'hidden');
		registry.reconcile([], [hidden]);
		expect(registry.panel(hidden.surfaceId)).toBeNull();
		registry.reconcile([hidden]);
		expect(registry.panel(hidden.surfaceId)).not.toBeNull();
		registry.reconcile([], [hidden]);
		expect(registry.panel(hidden.surfaceId)).toBeNull();
		registry.destroy();
		cache.flush();
	});

	it.each(['loading', 'stale', 'view-mismatch', 'panel-ahead'] as const)(
		'discards an attached panel with %s history instead of retaining it', async condition => {
			const loadTranscriptSnapshot = vi.fn(async (transcript: ActiveTranscriptState, chatId: string) => {
				seed(cache, chatId);
				transcript.installCachedSnapshot(chatId);
			});
			const { cache, registry } = fixture({ loadTranscriptSnapshot });
			const hidden = presentation('chat-view:window-hidden', 'hidden');
			try {
				const original = mountAttachedPanel(cache, registry, hidden);
				if (condition === 'loading') original.transcript.beginSnapshotLoad();
				else if (condition === 'stale') cache.markStale(hidden.chatId);
				else if (condition === 'view-mismatch') cache.replace(hidden.chatId, 'view-2', [message(1)], 1, null);
				else {
					registry.applyCommittedBatch({ chatId: hidden.chatId, transcriptViewId: 'view-1',
						firstOrdinal: 2, lastOrdinal: 2, messages: [message(2)], resendCandidates: [], noticeRevision: 0,
					});
					seed(cache, hidden.chatId);
				}
				registry.prepareForReconcile([]);
				registry.reconcile([], [hidden]);
				expect(registry.panel(hidden.surfaceId)).toBeNull();
				expect(await registry.loadChatSnapshot(hidden.chatId)).toBe(false);
				expect(loadTranscriptSnapshot).not.toHaveBeenCalled();
				registry.reconcile([hidden]);
				const restored = registry.panel(hidden.surfaceId)!;
				expect(restored).not.toBe(original);
				expect(restored.isPresentationVisible).toBe(true);
				expect(restored.transcript.entries).toEqual([message(1)]);
				expect(loadTranscriptSnapshot).toHaveBeenCalledTimes(condition === 'stale' ? 1 : 0);
			} finally {
				registry.destroy();
				cache.flush();
			}
		},
	);

	it.each([false, true])('rechecks hidden freshness before reveal (combined: %s)', retainInactive => {
		const loadTranscriptSnapshot = vi.fn();
		const { cache, registry } = fixture({ combineMessages: retainInactive, loadTranscriptSnapshot });
		const hidden = presentation('chat-view:window-hidden', 'hidden');
		const original = mountAttachedPanel(cache, registry, hidden);
		registry.prepareForReconcile([]);
		registry.reconcile([], [hidden]);
		cache.markStaleExcept(new Set());
		registry.prepareForReconcile([hidden]);
		registry.reconcile([hidden]);
		expect(registry.panel(hidden.surfaceId)).not.toBe(original);
		expect(loadTranscriptSnapshot).toHaveBeenCalledOnce();
		expect(registry.hasInactiveWindow('hidden')).toBe(false);
		registry.destroy();
		cache.flush();
	});

	it.each([false, true])('preserves visible desktop/mobile handoff without parking (combined: %s)', retainInactive => {
		const { cache, registry } = fixture({ combineMessages: retainInactive });
		const desktop = presentation('chat-view:window-one', 'chat-1');
		const original = mountAttachedPanel(cache, registry, desktop);
		const mobile = { ...desktop, presentation: 'mobile', windowId: null } as const;
		for (const descriptor of [mobile, desktop]) {
			registry.prepareForReconcile([descriptor]);
			registry.reconcile([descriptor]);
			expect(registry.panel(desktop.surfaceId)).toBe(original);
			expect(original.isPresentationVisible).toBe(true);
			expect(registry.hasInactiveWindow('chat-1')).toBe(false);
		}
		registry.reconcile([], [desktop]);
		registry.prepareForReconcile([mobile]);
		registry.reconcile([mobile]);
		expect(registry.panel(desktop.surfaceId)).not.toBe(original);
		registry.destroy();
		cache.flush();
	});

	it('keeps the reading target when a hidden panel is discarded', async () => {
		const { cache, registry } = fixture({ loadTranscriptSnapshot: async (transcript, chatId) => {
			seed(cache, chatId);
			transcript.installCachedSnapshot(chatId);
		} });
		const hidden = presentation('chat-view:window-hidden', 'hidden');
		const target = { kind: 'row', transcriptViewId: 'view-1', ordinal: 1, viewportOffset: -12 } as const;
		seed(cache, hidden.chatId);
		registry.reconcile([hidden]);
		const original = registry.panel(hidden.surfaceId)!;
		const view = port(target);
		view.prepareForHide = () => { view.captureRestoreTarget = () => ({ kind: 'end' }); };
		const detach = original.attachPresentation(view);
		registry.prepareForReconcile([]);
		registry.reconcile([], [hidden]);
		expect(original.captureRestoreTarget()).toEqual(target);
		detach();
		registry.discardFullscreenHiddenPanels();
		registry.reconcile([hidden]);
		await registry.loadChatSnapshot('hidden');
		expect(registry.panel(hidden.surfaceId)!.captureRestoreTarget()).toEqual(target);
		registry.destroy();
		cache.flush();
	});

	it('keeps 24 fullscreen-hidden cache bases pinned under background churn', () => {
		const { cache, registry } = fixture();
		const presentations = Array.from({ length: 25 }, (_, index) =>
			presentation(`chat-view:window-${index}`, `chat-${index}`));
		for (const { chatId } of presentations) seed(cache, chatId);
		registry.reconcile(presentations);
		const originals = presentations.map(({ surfaceId }) => registry.panel(surfaceId)!);
		for (const panel of originals) panel.attachPresentation(port({ kind: 'end' }));
		registry.prepareForReconcile(presentations.slice(0, 1));
		registry.reconcile(presentations.slice(0, 1), presentations.slice(1));
		for (let index = 0; index < 26; index++) seed(cache, `background-${index}`);
		for (let index = 0; index < presentations.length; index++) {
			const item = presentations[index]!;
			expect(registry.panel(item.surfaceId)).toBe(originals[index]);
			expect(cache.get(item.chatId)?.messages).toEqual([message(1)]);
		}
		expect(cache.get('background-0')).toBeNull();
		registry.destroy();
		cache.flush();
	});

	it.each(['stale', 'view-replacement', 'disconnect'] as const)('discards hidden panels on %s without loading hidden snapshots', async reason => {
		const loadTranscriptSnapshot = vi.fn();
		const { cache, registry } = fixture({ loadTranscriptSnapshot });
		const hidden = presentation('chat-view:window-hidden', 'hidden');
		const original = mountAttachedPanel(cache, registry, hidden);
		const visible = [presentation('chat-view:window-visible', 'visible')];
		if (reason === 'stale') visible.push(presentation('chat-view:window-duplicate', 'hidden'));
		seed(cache, 'visible');
		registry.reconcile([...visible, hidden]);
		const bystanders = visible.map(({ surfaceId }) => registry.panel(surfaceId));
		registry.prepareForReconcile(visible);
		registry.reconcile(visible, [hidden]);
		if (reason === 'stale') registry.markChatStale('hidden');
		else if (reason === 'view-replacement') registry.handleViewReplacement('hidden');
		else registry.discardFullscreenHiddenPanels();
		expect(registry.panel(hidden.surfaceId)).toBeNull();
		expect(cache.get('hidden')?.stale).toBe(true);
		expect(loadTranscriptSnapshot).not.toHaveBeenCalled();
		for (const [index, { surfaceId }] of visible.entries()) {
			expect(registry.panel(surfaceId)).toBe(bystanders[index]);
		}
		expect(registry.visibleChatIds()).toEqual(visible.map(({ chatId }) => chatId));
		registry.reconcile(visible, [hidden]);
		expect(registry.panel(hidden.surfaceId)).toBeNull();
		registry.reconcile([...visible, hidden]);
		expect(registry.panel(hidden.surfaceId)).not.toBe(original);
		expect(loadTranscriptSnapshot).toHaveBeenCalledOnce();
		registry.destroy();
		cache.flush();
	});

	it('discards a retained panel on a live gap and leaves recovery for reveal', async () => {
		const loadTranscriptSnapshot = vi.fn();
		const { cache, registry } = fixture({ loadTranscriptSnapshot });
		const hidden = presentation('chat-view:window-hidden', 'hidden');
		mountAttachedPanel(cache, registry, hidden);
		registry.reconcile([], [hidden]);
		expect(registry.applyCommittedBatch({ chatId: 'hidden', transcriptViewId: 'view-1',
			firstOrdinal: 3, lastOrdinal: 3, messages: [message(3)], resendCandidates: [], noticeRevision: 0,
		}).kind).toBe('chat-recovery-required');
		expect(registry.panel(hidden.surfaceId)).toBeNull();
		expect(await registry.loadChatSnapshot('hidden')).toBe(false);
		expect(loadTranscriptSnapshot).not.toHaveBeenCalled();
		registry.reconcile([hidden]);
		expect(loadTranscriptSnapshot).toHaveBeenCalledOnce();
		registry.destroy();
		cache.flush();
	});

	it.each(['host', 'chat', 'tab', 'mobile', 'delete'] as const)('does not retain a fullscreen panel after a %s change', kind => {
		const { cache, registry } = fixture();
		const hidden = presentation('chat-view:window-hidden', 'hidden');
		mountAttachedPanel(cache, registry, hidden);
		registry.reconcile([], [hidden]);
		if (kind === 'delete') registry.removeChat('hidden');
		else if (kind === 'tab') registry.reconcile([]);
		else if (kind === 'mobile') registry.reconcile([], [{ ...hidden, presentation: 'mobile', windowId: null }]);
		else if (kind === 'host') registry.reconcile([], [{ ...hidden, presentation: 'window-other', windowId: 'window-other' }]);
		else registry.reconcile([], [{ ...hidden, chatId: 'replacement' }]);
		expect(registry.panel(hidden.surfaceId)).toBeNull();
		registry.destroy();
		cache.flush();
	});

	it('targets only settled visible admitted transcript errors for foreground recovery', () => {
		const { cache, registry } = fixture();
		const chatIds = ['chat-1', 'healthy', 'loading', 'hidden', 'deferred', 'unavailable'];
		for (const chatId of chatIds) seed(cache, chatId);
		registry.reconcile([
			presentation('chat-view:window-left', 'chat-1'),
			presentation('chat-view:window-right', 'chat-1'),
			presentation('chat-view:window-healthy', 'healthy'),
			presentation('chat-view:window-loading', 'loading'),
			presentation('chat-view:window-hidden', 'hidden'),
			presentation('chat-view:window-deferred', 'deferred', 'deferred'),
			presentation('chat-view:window-unavailable', 'unavailable'),
		]);
		for (const chatId of ['chat-1', 'loading', 'hidden', 'deferred', 'unavailable']) {
			const [panel] = registry.panelsForChat(chatId);
			if (!panel) throw new Error(`Expected panel ${chatId}`);
			const epoch = panel.transcript.beginSnapshotLoad();
			panel.transcript.failSnapshotLoad(chatId, epoch, 'transient failure', true);
		}
		for (const panel of registry.panelsForChat('chat-1')) {
			const epoch = panel.transcript.beginSnapshotLoad();
			panel.transcript.failSnapshotLoad('chat-1', epoch, 'transient failure', true);
		}
		registry.panel('chat-view:window-loading')!.transcript.beginSnapshotLoad();
		registry.panel('chat-view:window-hidden')!.prepareForHide();
		registry.panel('chat-view:window-unavailable')!.transcript.historyState = {
			kind: 'degraded',
			errorCode: 'CARRYOVER_NOT_IMPORTED',
			retryable: false,
		};

		expect(registry.visibleErroredChatIds()).toEqual(['chat-1']);
		registry.destroy();
		cache.flush();
	});

	it('never grants a retained panel composer ownership', () => {
		const hidden = presentation('chat-view:window-hidden', 'hidden');
		const { cache, registry } = fixture({ getSelectedChatId: () => 'hidden', getComposerAnchorSurfaceId: () => hidden.surfaceId });
		const original = mountAttachedPanel(cache, registry, hidden);
		expect(registry.composerPanel).toBe(original);
		registry.reconcile([], [hidden]);
		expect(registry.composerPanel).toBeNull();
		registry.reconcile([hidden]);
		expect(registry.composerPanel).toBe(original);
		registry.destroy();
		cache.flush();
	});

	it('protects the entire incoming set before hydrating panels from storage', () => {
		const { cache, registry } = fixture({ maxHiddenEntries: 1 });
		const visible = ['first', 'second', 'third'].map((id) =>
			presentation(`chat-view:window-${id}`, `chat-${id}`),
		);
		try {
			for (const { chatId } of visible) {
				seed(cache, chatId);
				cache.flush();
			}
			expect(cache.get(visible[0]!.chatId)).toBeNull();
			registry.reconcile(visible);
			for (const { chatId, surfaceId } of visible) {
				expect(cache.get(chatId)?.messages).toEqual([message(1)]);
				expect(registry.panel(surfaceId)?.transcript.entries).toEqual([message(1)]);
			}
		} finally {
			registry.destroy();
			cache.flush();
		}
	});

	it.each([false, true])(
		'keeps visible chats cached after switching at the window limit (retain inactive: %s)',
		async (retainInactive) => {
			const { cache, registry } = fixture({
				combineMessages: retainInactive,
				loadTranscriptSnapshot: async (transcript, chatId) => {
					seed(cache, chatId);
					transcript.installCachedSnapshot(chatId);
					cache.flush();
				},
			});
			const visible = Array.from({ length: WORKSPACE_WINDOW_RESOURCE_CEILING }, (_, index) =>
				presentation(`chat-view:window-${index}`, `chat-${index}`),
			);
			function applyMessage(chatId: string, ordinal: number) {
				return registry.applyCommittedBatch({
					chatId,
					transcriptViewId: 'view-1',
					messages: [message(ordinal)],
					firstOrdinal: ordinal,
					lastOrdinal: ordinal,
					resendCandidates: [],
					noticeRevision: 0,
				});
			}
			try {
				registry.reconcile(visible);
				await Promise.all(visible.map(({ chatId }) => registry.loadChatSnapshot(chatId)));
				const outgoing = visible[visible.length - 1]!;
				visible[visible.length - 1] = presentation(outgoing.surfaceId, 'chat-new');
				registry.prepareForReconcile(visible);
				registry.reconcile(visible);
				await registry.loadChatSnapshot('chat-new');
				for (const { chatId, surfaceId } of visible) {
					expect(applyMessage(chatId, 2)).toEqual({ kind: 'applied', localRecoverySurfaceIds: [] });
					expect(
						registry.panel(surfaceId)?.transcript.entries.map(({ ordinal }) => ordinal),
					).toEqual([1, 2]);
				}
				for (const ordinal of [2, 3]) {
					expect(applyMessage(outgoing.chatId, ordinal)).toEqual({
						kind: 'applied',
						localRecoverySurfaceIds: [],
					});
				}
				expect(cache.get(outgoing.chatId)?.lastOrdinal).toBe(3);
				expect(registry.hasInactiveWindow(outgoing.chatId)).toBe(retainInactive);
				for (let index = 0; index < CHAT_TRANSCRIPT_CACHE_LIMIT; index += 1) {
					seed(cache, `background-${index}`);
					cache.flush();
				}
				for (let index = 0; index < CHAT_TRANSCRIPT_CACHE_LIMIT; index += 1) {
					expect(cache.get(`background-${index}`)?.lastOrdinal).toBe(1);
				}
				for (const { chatId } of visible) {
					expect(cache.get(chatId)?.lastOrdinal).toBe(2);
				}
				expect(cache.get(outgoing.chatId)).toBeNull();
			} finally {
				registry.destroy();
				cache.flush();
			}
		},
	);

	it.each(['close', 'delete', 'destroy'] as const)(
		'releases visible cache protection on %s without releasing a remaining duplicate',
		(action) => {
			const { cache, registry } = fixture({ maxHiddenEntries: 1 });
			seed(cache);
			const remaining = presentation('chat-view:window-right', 'chat-1');
			registry.reconcile([presentation('chat-view:window-left', 'chat-1'), remaining]);
			registry.reconcile([remaining]);
			seed(cache, 'background');
			seed(cache, 'background-next');
			expect(cache.get('chat-1')).not.toBeNull();
			expect(cache.get('background')).toBeNull();

			switch (action) {
				case 'close':
					registry.reconcile([]);
					break;
				case 'delete':
					registry.removeChat('chat-1');
					expect(cache.get('chat-1')).toBeNull();
					seed(cache);
					break;
				case 'destroy':
					registry.destroy();
					break;
			}
			seed(cache, 'background-new');
			expect(cache.get('chat-1')).toBeNull();
			expect(cache.get('background-new')).not.toBeNull();
			registry.destroy();
			cache.flush();
		},
	);

	it.each([false, true])(
		'keeps moved chats cached while creating a new panel (retain inactive: %s)',
		async (retainInactive) => {
			const { cache, registry } = fixture({
				maxHiddenEntries: 2,
				combineMessages: retainInactive,
				loadTranscriptSnapshot: async (transcript, chatId) => {
					seed(cache, chatId);
					transcript.installCachedSnapshot(chatId);
				},
			});
			seed(cache, 'chat-1');
			seed(cache, 'chat-2');
			registry.reconcile([
				presentation('chat-view:window-left', 'chat-1'),
				presentation('chat-view:window-right', 'chat-2'),
			]);
			seed(cache, 'background-a');
			seed(cache, 'background-b');
			registry
				.prepareChatSurfaceTransfer({
					chatId: 'chat-1',
					sourceSurfaceId: 'chat-view:window-left',
					destinationSurfaceId: 'chat-view:window-right',
				})
				.publish();
			registry.reconcile([
				presentation('chat-view:window-left', 'chat-new'),
				presentation('chat-view:window-right', 'chat-1'),
			]);
			await registry.loadChatSnapshot('chat-new');
			expect(cache.get('chat-1')).not.toBeNull();
			expect(cache.get('chat-2')).toBeNull();
			expect(cache.get('chat-new')).not.toBeNull();
			expect(registry.panel('chat-view:window-right')?.transcript.entries).toEqual([message(1)]);
			registry.destroy();
			cache.flush();
		},
	);

	it('restores an expanded transcript immediately after rapid chat switches', () => {
		const { cache, registry } = fixture({ combineMessages: true });
		seed(cache, 'chat-1');
		seed(cache, 'chat-2');
		switchPanel(registry, 'chat-1');
		const first = registry.panel('chat-view:window-left')?.transcript;
		if (!first) throw new Error('Expected first transcript');
		registry.applyCommittedBatch({
			chatId: 'chat-1',
			transcriptViewId: 'view-1',
			messages: Array.from({ length: 249 }, (_, index) => message(index + 2)),
			firstOrdinal: 2,
			lastOrdinal: 250,
			resendCandidates: [],
			noticeRevision: 0,
		});
		first.revealAllLoadedMessages();
		expect(first.entries).toHaveLength(250);
		expect(cache.get('chat-1')?.messages).toHaveLength(100);

		switchPanel(registry, 'chat-2');
		expect(registry.hasInactiveWindow('chat-1')).toBe(true);
		switchPanel(registry, 'chat-1');
		const restored = registry.panel('chat-view:window-left')?.transcript;
		expect(restored).toBe(first);
		expect(restored?.entries.map((entry) => entry.ordinal)).toEqual(
			Array.from({ length: 250 }, (_, index) => index + 1),
		);
		expect(restored?.visibleRows[0]).toMatchObject({ kind: 'message', ordinal: 1 });
		expect(registry.hasInactiveWindow('chat-1')).toBe(false);
		registry.destroy();
		cache.flush();
	});

	it('keeps parked windows current through background commits without changing cache fanout', () => {
		const { cache, registry } = fixture({ combineMessages: true });
		seed(cache, 'chat-1');
		seed(cache, 'chat-2');
		switchPanel(registry, 'chat-1');
		const first = registry.panel('chat-view:window-left')?.transcript;
		switchPanel(registry, 'chat-2');
		const cacheApply = vi.spyOn(cache, 'applyMessages');
		registry.applyCommittedBatch({
			chatId: 'chat-1',
			transcriptViewId: 'view-1',
			messages: [message(2)],
			firstOrdinal: 2,
			lastOrdinal: 2,
			resendCandidates: [],
			noticeRevision: 0,
		});
		expect(cacheApply).toHaveBeenCalledOnce();
		switchPanel(registry, 'chat-1');
		expect(registry.panel('chat-view:window-left')?.transcript).toBe(first);
		expect(first?.entries.map((entry) => entry.ordinal)).toEqual([1, 2]);
		registry.destroy();
		cache.flush();
	});

	it('keeps an expanded parked window visible through standalone overlay changes', () => {
		const { cache, registry } = fixture({ combineMessages: true });
		seed(cache, 'chat-1');
		seed(cache, 'chat-2');
		switchPanel(registry, 'chat-1');
		const first = registry.panel('chat-view:window-left')?.transcript;
		if (!first) throw new Error('Expected first transcript');
		registry.applyCommittedBatch({
			chatId: 'chat-1', transcriptViewId: 'view-1',
			messages: Array.from({ length: 249 }, (_, index) => message(index + 2)),
			firstOrdinal: 2, lastOrdinal: 250, resendCandidates: [], noticeRevision: 0,
		});
		first.revealAllLoadedMessages();
		switchPanel(registry, 'chat-2');

		registry.appendServerNotice('chat-1', 'info', 'background notice');
		switchPanel(registry, 'chat-1');

		expect(registry.panel('chat-view:window-left')?.transcript).toBe(first);
		expect(first.visibleRows.find((row) => row.kind === 'message')).toMatchObject({ ordinal: 1 });
		registry.destroy();
		cache.flush();
	});

	it('falls back to the bounded cache when retention is disabled or the view changes', () => {
		const { cache, registry } = fixture({ combineMessages: true });
		seed(cache, 'chat-1');
		seed(cache, 'chat-2');
		switchPanel(registry, 'chat-1');
		const first = registry.panel('chat-view:window-left')?.transcript;
		switchPanel(registry, 'chat-2');
		registry.handleViewReplacement('chat-1');
		expect(registry.hasInactiveWindow('chat-1')).toBe(false);
		cache.replace('chat-1', 'view-2', [message(1)], 1, null);
		switchPanel(registry, 'chat-1');
		expect(registry.panel('chat-view:window-left')?.transcript).not.toBe(first);
		switchPanel(registry, 'chat-2');
		registry.setCombineMessages(false);
		expect(registry.hasInactiveWindow('chat-1')).toBe(false);
		switchPanel(registry, 'chat-1');
		expect(registry.panel('chat-view:window-left')?.transcript).not.toBe(first);
		registry.destroy();
		cache.flush();
	});

	it('commits one cache batch and fans it out to duplicate-chat surfaces', () => {
		const { cache, registry } = fixture();
		seed(cache);
		registry.reconcile([
			presentation('chat-view:window-left', 'chat-1'),
			presentation('chat-view:window-right', 'chat-1'),
		]);
		const applyMessages = vi.spyOn(cache, 'applyMessages');

		const result = registry.applyCommittedBatch({
			chatId: 'chat-1',
			transcriptViewId: 'view-1',
			messages: [message(2)],
			firstOrdinal: 2,
			lastOrdinal: 2,
			resendCandidates: [],
			noticeRevision: 0,
		});

		expect(result).toEqual({ kind: 'applied', localRecoverySurfaceIds: [] });
		expect(applyMessages).toHaveBeenCalledOnce();
		expect(
			registry.panel('chat-view:window-left')?.transcript.entries.map((entry) => entry.ordinal),
		).toEqual([1, 2]);
		expect(
			registry.panel('chat-view:window-right')?.transcript.entries.map((entry) => entry.ordinal),
		).toEqual([1, 2]);
		cache.flush();
	});

	it('holds live shared commits behind a fixed reconnect replay watermark', () => {
		const { cache, registry } = fixture();
		seed(cache);
		registry.reconcile([
			presentation('chat-view:window-left', 'chat-1'),
			presentation('chat-view:window-right', 'chat-1'),
		]);
		const applyMessages = vi.spyOn(cache, 'applyMessages');
		const replayToken = registry.beginReconnectReplay('chat-1', 'view-1');

		expect(
			registry.applyReconnectReplayPage(replayToken, 'chat-1', {
				transcriptViewId: 'view-1',
				messages: [message(2)],
				firstOrdinal: 2,
				lastOrdinal: 2,
				resendCandidates: [],
				noticeRevision: 0,
			}),
		).toBe('applied');
		expect(
			registry.applyCommittedBatch({
				chatId: 'chat-1',
				transcriptViewId: 'view-1',
				messages: [message(4)],
				firstOrdinal: 4,
				lastOrdinal: 4,
				resendCandidates: [],
				noticeRevision: 0,
			}),
		).toEqual({ kind: 'applied', localRecoverySurfaceIds: [] });

		expect(cache.readAppliedCursor('chat-1')?.lastOrdinal).toBe(2);
		expect(
			registry.panel('chat-view:window-left')?.transcript.entries.map((entry) => entry.ordinal),
		).toEqual([1, 2]);
		expect(
			registry.applyReconnectReplayPage(replayToken, 'chat-1', {
				transcriptViewId: 'view-1',
				messages: [message(3)],
				firstOrdinal: 3,
				lastOrdinal: 3,
				resendCandidates: [],
				noticeRevision: 0,
			}),
		).toBe('applied');
		expect(registry.finishReconnectReplay(replayToken, 'chat-1')).toBe('applied');

		expect(applyMessages).toHaveBeenCalledTimes(3);
		expect(cache.readAppliedCursor('chat-1')?.lastOrdinal).toBe(4);
		for (const surfaceId of ['chat-view:window-left', 'chat-view:window-right'] as const) {
			expect(registry.panel(surfaceId)?.transcript.entries.map((entry) => entry.ordinal)).toEqual([
				1, 2, 3, 4,
			]);
		}
		cache.flush();
	});

	it('does not replay an aborted panel buffer across a sibling panel fresh view', () => {
		const { cache, registry } = fixture();
		seed(cache);
		registry.reconcile([
			presentation('chat-view:window-left', 'chat-1'),
			presentation('chat-view:window-right', 'chat-1'),
		]);
		const left = registry.panel('chat-view:window-left')!.transcript;
		const right = registry.panel('chat-view:window-right')!.transcript;
		const leftEpoch = left.beginSnapshotLoad();
		registry.applyCommittedBatch({
			chatId: 'chat-1',
			transcriptViewId: 'view-1',
			messages: [message(2)],
			firstOrdinal: 2,
			lastOrdinal: 2,
			resendCandidates: [],
			noticeRevision: 0,
		});
		const rightEpoch = right.beginSnapshotLoad();
		expect(right.setFromPage('chat-1', {
			transcriptViewId: 'view-2',
			messages: [message(1)],
			lastOrdinal: 1,
			pageOldestOrdinal: 1,
			pageNewestOrdinal: 1,
			nextBeforeOrdinal: null,
			hasMore: false,
			resendCandidates: [],
		}, rightEpoch)).toBe('applied');

		left.abortSnapshotLoad(leftEpoch);

		expect(cache.readAppliedCursor('chat-1')).toMatchObject({
			transcriptViewId: 'view-2',
			stale: false,
		});
		expect(right.transcriptViewId).toBe('view-2');
		expect(left.transcriptViewId).toBe('view-1');
		expect(left.entries.map(entry => entry.ordinal)).toEqual([1]);
		registry.destroy();
		cache.flush();
	});

	it('shows a server notice only in the chat it belongs to', () => {
		const { cache, registry } = fixture({ getSelectedChatId: () => 'chat-2' });
		seed(cache);
		seed(cache, 'chat-2');
		registry.reconcile([
			presentation('chat-view:window-left', 'chat-1'),
			presentation('chat-view:window-right', 'chat-2'),
		]);
		registry.appendServerNotice('chat-1', 'error', 'late failure');
		expect(registry.panel('chat-view:window-left')!.transcript.localNotices).toHaveLength(1);
		expect(registry.panel('chat-view:window-right')!.transcript.localNotices).toEqual([]);
		cache.flush();
	});

	it('keeps notices and resend choices of a live commit that waits for a reconnect replay', () => {
		const { cache, registry, overlays } = fixture();
		seed(cache);
		registry.reconcile([presentation('chat-view:window-left', 'chat-1')]);
		const overlay = overlays.forChat('chat-1');
		const commit = (ordinal: number) => ({
			chatId: 'chat-1', transcriptViewId: 'view-1', messages: [message(ordinal)],
			firstOrdinal: ordinal, lastOrdinal: ordinal, resendCandidates: [candidate(ordinal)],
			noticeRevision: registry.noticeRevisionFor('chat-1'),
		});
		const shown = () => overlay.notices.map((notice) => notice.content);
		registry.appendLocalNotice('chat-1', 'warning', 'before replay');
		const token = registry.beginReconnectReplay('chat-1', 'view-1');
		expect(registry.applyReconnectReplayPage(token, 'chat-1', commit(2))).toBe('applied');
		registry.appendLocalNotice('chat-1', 'warning', 'before live commit');
		registry.applyCommittedBatch(commit(3));
		registry.appendLocalNotice('chat-1', 'warning', 'after live commit');

		expect(overlay.resendCandidates).toEqual([candidate(2)]);
		expect(shown()).toEqual(['before live commit', 'after live commit']);
		expect(registry.finishReconnectReplay(token, 'chat-1')).toBe('applied');
		expect(overlay.resendCandidates).toEqual([candidate(3)]);
		expect(shown()).toEqual(['after live commit']);
		cache.flush();
	});

	it('keeps the newest resend choices and clears old progress when a live commit overtakes the latest page', async () => {
		const { cache, registry, overlays } = fixture();
		const rows = (first: number, last: number) =>
			Array.from({ length: last - first + 1 }, (_, index) => message(first + index));
		cache.replace('chat-1', 'view-1', rows(51, 100), 100, 51);
		registry.reconcile([presentation('chat-view:window-left', 'chat-1')]);
		const { transcript } = registry.panel('chat-view:window-left')!;
		const overlay = overlays.forChat('chat-1');
		const response = (first: number, last: number, resendCandidates: ResendCandidate[] = []) => ({
			chatId: 'chat-1', limit: 50, historyState: { kind: 'complete' as const }, transcriptViewId: 'view-1',
			messages: rows(first, last), lastOrdinal: 100, pageOldestOrdinal: first, pageNewestOrdinal: last,
			nextBeforeOrdinal: first === 1 ? null : first, hasMore: first !== 1, resendCandidates,
		});
		const latest = Promise.withResolvers<ReturnType<typeof response>>();
		vi.spyOn(chatsApi, 'getChatMessages')
			.mockResolvedValueOnce(response(1, 50))
			.mockReturnValueOnce(latest.promise);
		await expect(transcript.navigateToWindow('chat-1', 'initial')).resolves.toBe('loaded');
		registry.appendLocalNotice('chat-1', 'progress', 'old progress');
		expect(transcript.visibleRows.at(-1)).toMatchObject({ kind: 'message', ordinal: 50 });

		const returning = transcript.navigateToWindow('chat-1', 'latest');
		registry.applyCommittedBatch({
			chatId: 'chat-1', transcriptViewId: 'view-1', messages: [message(101)],
			firstOrdinal: 101, lastOrdinal: 101, resendCandidates: [candidate(101)],
			noticeRevision: registry.noticeRevisionFor('chat-1'),
		});
		latest.resolve(response(51, 100, [candidate(45)]));

		await expect(returning).resolves.toBe('loaded');
		expect(transcript.visibleRows.at(-1)).toMatchObject({ kind: 'message', ordinal: 101 });
		expect(overlay.resendCandidates).toEqual([candidate(101)]);
		registry.destroy();
		cache.flush();
	});

	it.each(['abort', 'abort-all', 'supersede'] as const)('fences snapshots when %s discards buffered live commits', operation => {
		const { cache, registry } = fixture();
		seed(cache);
		const token = registry.beginReconnectReplay('chat-1', 'view-1');
		const snapshot = cache.trackSnapshotRead('chat-1');
		try {
			registry.applyCommittedBatch({
				chatId: 'chat-1', transcriptViewId: 'view-1', messages: [message(2)],
				firstOrdinal: 2, lastOrdinal: 2, resendCandidates: [], noticeRevision: 0,
			});
			expect(cache.get('chat-1')?.stale).toBe(false);
			if (operation === 'abort') registry.abortReconnectReplay(token, 'chat-1');
			else if (operation === 'abort-all') registry.abortReconnectReplays();
			else registry.beginReconnectReplay('chat-1', 'view-1');
			expect(snapshot.isCurrent()).toBe(false);
			expect(cache.readAppliedCursor('chat-1')).toMatchObject({ stale: true, lastOrdinal: 1 });
		} finally {
			snapshot.release();
			registry.destroy();
			cache.flush();
			localStorage.clear();
		}
	});

	it('keeps duplicate surfaces independent while sharing lifecycle identity', () => {
		const { cache, registry } = fixture();
		seed(cache);
		registry.reconcile([
			presentation('chat-view:window-left', 'chat-1'),
			presentation('chat-view:window-right', 'chat-1'),
		]);
		const left = registry.panel('chat-view:window-left');
		const right = registry.panel('chat-view:window-right');

		left?.scroll.setPinnedToBottom(false);

		expect(left?.scroll.isPinnedToBottom).toBe(false);
		expect(right?.scroll.isPinnedToBottom).toBe(true);
		expect(left?.lifecycle).toBe(right?.lifecycle);
		cache.flush();
	});

	it('binds the composer only when anchor, selection, and rendered panel agree', () => {
		let anchorSurfaceId: ChatViewSurfaceId | null = 'chat-view:window-left';
		let selectedChatId: string | null = 'chat-1';
		const { cache, registry } = fixture({
			getComposerAnchorSurfaceId: () => anchorSurfaceId,
			getSelectedChatId: () => selectedChatId,
		});
		seed(cache, 'chat-1');
		seed(cache, 'chat-2');
		registry.reconcile([
			presentation('chat-view:window-left', 'chat-1'),
			presentation('chat-view:window-right', 'chat-2'),
		]);

		expect(registry.composerPanel?.surfaceId).toBe('chat-view:window-left');
		expect(registry.isComposerTarget('chat-view:window-left', 'chat-1')).toBe(true);

		selectedChatId = 'chat-2';
		expect(registry.composerPanel).toBeNull();
		expect(registry.isComposerTarget('chat-view:window-left', 'chat-1')).toBe(false);

		anchorSurfaceId = 'chat-view:window-right';
		expect(registry.composerPanel?.surfaceId).toBe('chat-view:window-right');

		anchorSurfaceId = 'chat-view:window-missing';
		expect(registry.composerPanel).toBeNull();
		registry.destroy();
		cache.flush();
	});

	it('keeps duplicate draft panels deferred from transcript snapshots', async () => {
		const loadTranscriptSnapshot = vi.fn(async () => {
			throw new Error('Draft panels must not request a server transcript');
		});
		const { cache, registry } = fixture({ loadTranscriptSnapshot });

		registry.reconcile([
			presentation('chat-view:window-left', 'chat-1', 'deferred'),
			presentation('chat-view:window-right', 'chat-1', 'deferred'),
		]);
		await Promise.resolve();

		expect(registry.panel('chat-view:window-left')).not.toBeNull();
		expect(registry.panel('chat-view:window-right')).not.toBeNull();
		await expect(registry.loadChatSnapshot('chat-1')).resolves.toBe(false);
		expect(loadTranscriptSnapshot).not.toHaveBeenCalled();
		registry.destroy();
		cache.flush();
	});

	it('hydrates retained duplicate panels once when their draft becomes admitted', async () => {
		const loadTranscriptSnapshot = vi.fn(
			async (transcript, chatId: string, options: ChatLoadMessagesOptions) => {
				transcript.transcriptCache.replace(chatId, 'view-1', [message(1)], 1, null);
				transcript.installCachedSnapshot(chatId);
				expect(options).toEqual({ signal: expect.any(AbortSignal) });
			},
		);
		const { cache, registry } = fixture({ loadTranscriptSnapshot });
		const deferredPresentations = [
			presentation('chat-view:window-left', 'chat-1', 'deferred'),
			presentation('chat-view:window-right', 'chat-1', 'deferred'),
		];
		registry.reconcile(deferredPresentations);
		await Promise.resolve();
		await Promise.resolve();
		const left = registry.panel('chat-view:window-left');
		const right = registry.panel('chat-view:window-right');
		if (!left || !right) throw new Error('Expected duplicate draft panels');
		left.scroll.setPinnedToBottom(false);

		registry.reconcile([
			presentation('chat-view:window-left', 'chat-1'),
			presentation('chat-view:window-right', 'chat-1'),
		]);

		expect(registry.panel('chat-view:window-left')).toBe(left);
		expect(registry.panel('chat-view:window-right')).toBe(right);
		await vi.waitFor(() => {
			expect(loadTranscriptSnapshot).toHaveBeenCalledOnce();
			expect(left.transcript.entries.map((entry) => entry.ordinal)).toEqual([1]);
			expect(right.transcript.entries.map((entry) => entry.ordinal)).toEqual([1]);
		});
		expect(loadTranscriptSnapshot).toHaveBeenCalledWith(left.transcript, 'chat-1', {
			signal: expect.any(AbortSignal),
		});
		expect(left.scroll.isPinnedToBottom).toBe(false);
		expect(right.scroll.isPinnedToBottom).toBe(true);
		registry.destroy();
		cache.flush();
	});

	it('hands admission hydration to a retained duplicate when its loader is removed', async () => {
		const release = Promise.withResolvers<void>();
		const loadTranscriptSnapshot = vi.fn(
			async (transcript, chatId: string, _options: ChatLoadMessagesOptions) => {
				const epoch = transcript.beginSnapshotLoad();
				await release.promise;
				transcript.setFromPage(
					chatId,
					{
						transcriptViewId: 'view-1',
						messages: [message(1)],
						lastOrdinal: 1,
						pageOldestOrdinal: 1,
						pageNewestOrdinal: 1,
						nextBeforeOrdinal: null,
						hasMore: false,
						resendCandidates: [],
					},
					epoch,
				);
			},
		);
		const { cache, registry } = fixture({ loadTranscriptSnapshot });
		registry.reconcile([
			presentation('chat-view:window-left', 'chat-1', 'deferred'),
			presentation('chat-view:window-right', 'chat-1', 'deferred'),
		]);
		await Promise.resolve();
		const retained = registry.panel('chat-view:window-right');
		if (!retained) throw new Error('Expected retained draft panel');

		registry.reconcile([
			presentation('chat-view:window-left', 'chat-1'),
			presentation('chat-view:window-right', 'chat-1'),
		]);
		await vi.waitFor(() => expect(loadTranscriptSnapshot).toHaveBeenCalledOnce());
		registry.reconcile([presentation('chat-view:window-right', 'chat-1')]);
		release.resolve();

		await vi.waitFor(() => {
			expect(loadTranscriptSnapshot).toHaveBeenCalledTimes(2);
			expect(retained.transcript.entries.map((entry) => entry.ordinal)).toEqual([1]);
		});
		expect(registry.panel('chat-view:window-right')).toBe(retained);
		expect(loadTranscriptSnapshot.mock.calls.map((call) => call[2])).toEqual([
			{ signal: expect.any(AbortSignal) },
			{ signal: expect.any(AbortSignal) },
		]);
		registry.destroy();
		cache.flush();
	});

	it('loads one snapshot and hydrates every current duplicate-chat surface', async () => {
		const { cache, registry } = fixture();
		seed(cache);
		registry.reconcile([
			presentation('chat-view:window-left', 'chat-1'),
			presentation('chat-view:window-right', 'chat-1'),
		]);
		const left = registry.panel('chat-view:window-left');
		const right = registry.panel('chat-view:window-right');
		if (!left || !right) throw new Error('Expected duplicate panels');
		const loadMessages = vi.spyOn(left.transcript, 'loadMessages').mockImplementation(async () => {
			cache.replace('chat-1', 'view-2', [message(1), message(2)], 2, null);
			left.transcript.activateChat('chat-1');
			return left.transcript.chatMessages;
		});

		await expect(registry.loadChatSnapshot('chat-1')).resolves.toBe(true);

		expect(loadMessages).toHaveBeenCalledOnce();
		expect(left.transcript.transcriptViewId).toBe('view-2');
		expect(right.transcript.transcriptViewId).toBe('view-2');
		expect(right.transcript.entries.map((item) => item.ordinal)).toEqual([1, 2]);
		cache.flush();
	});

	it('retires a successful load before a queued handoff retry joins it', async () => {
		const cache = new ChatTranscriptCache({ limit: 100, persistenceDelayMs: 60_000 });
		const { attempts, loadTranscriptSnapshot } = controlledSnapshotLoader(cache);
		const { registry } = fixture({ cache, loadTranscriptSnapshot });
		seed(cache);
		registry.reconcile([
			presentation('chat-view:window-left', 'chat-1'),
			presentation('chat-view:window-right', 'chat-1'),
		]);
		const right = registry.panel('chat-view:window-right')!.transcript;
		const originalInstall = right.installCachedSnapshot.bind(right);
		let followUp: Promise<boolean> | undefined;
		let scheduled = false;
		const handoff = vi.spyOn(right, 'installCachedSnapshot').mockImplementation(chatId => {
			if (!scheduled) {
				scheduled = true;
				queueMicrotask(() => {
					followUp = registry.loadChatSnapshot(chatId, { force: true });
				});
			}
			return originalInstall(chatId);
		});
		try {
			const initial = registry.loadChatSnapshot('chat-1');
			attempts[0]?.succeed();

			await vi.waitFor(() => expect(followUp).toBeDefined());
			expect(followUp).not.toBe(initial);
			expect(attempts).toHaveLength(2);
			await expect(initial).resolves.toBe(true);
			attempts[1]?.succeed();
			await expect(followUp).resolves.toBe(true);
		} finally {
			handoff.mockRestore();
			registry.destroy();
			cache.flush();
		}
	});

	it('shares one initial snapshot request across duplicate-chat surfaces', async () => {
		const loadTranscriptSnapshot = vi.fn(async (transcript, chatId: string) => {
			transcript.transcriptCache.replace(chatId, 'view-1', [message(1)], 1, null);
			transcript.installCachedSnapshot(chatId);
		});
		const { cache, registry } = fixture({
			loadTranscriptSnapshot,
			getComposerAnchorSurfaceId: () => 'chat-view:window-left',
			getSelectedChatId: () => 'chat-1',
		});

		registry.reconcile([
			presentation('chat-view:window-left', 'chat-1'),
			presentation('chat-view:window-right', 'chat-1'),
		]);

		await vi.waitFor(() => {
			expect(loadTranscriptSnapshot).toHaveBeenCalledOnce();
			expect(registry.panel('chat-view:window-left')?.transcript.entries).toHaveLength(1);
			expect(registry.panel('chat-view:window-right')?.transcript.entries).toHaveLength(1);
		});
		registry.destroy();
		cache.flush();
	});

	it('forces one shared retry operation by aborting the active attempt and carrying merged demand', async () => {
		const cache = new ChatTranscriptCache({ limit: 100, persistenceDelayMs: 60_000 });
		const { attempts, loadTranscriptSnapshot } = controlledSnapshotLoader(cache);
		const { registry } = fixture({ cache, loadTranscriptSnapshot });
		seed(cache);
		switchPanel(registry, 'chat-1');
		const initial = registry.loadChatSnapshot('chat-1', { minimumLimit: 1, purpose: 'activation' });
		const waiter = registry.loadChatSnapshot('chat-1', { minimumLimit: 1 });
		const retry = registry.loadChatSnapshot('chat-1', {
			minimumLimit: 2,
			purpose: 'activation',
			force: true,
		});

		expect(waiter).toBe(initial);
		expect(retry).toBe(initial);
		expect(attempts[0]?.options.signal?.aborted).toBe(true);
		await vi.waitFor(() => expect(attempts).toHaveLength(2));
		expect(attempts[1]?.options.minimumLimit).toBe(2);
		expect(attempts[1]?.options.purpose).toBe('activation');
		expect(attempts[1]?.options.signal?.aborted).toBe(false);
		attempts[1]?.succeed();

		await expect(Promise.all([initial, waiter, retry])).resolves.toEqual([true, true, true]);
		registry.destroy();
		cache.flush();
	});

	it('clears activation on a forced retry that does not explicitly supply it', async () => {
		const cache = new ChatTranscriptCache({ limit: 100, persistenceDelayMs: 60_000 });
		const { attempts, loadTranscriptSnapshot } = controlledSnapshotLoader(cache);
		const { registry } = fixture({ cache, loadTranscriptSnapshot });
		seed(cache);
		switchPanel(registry, 'chat-1');
		const initial = registry.loadChatSnapshot('chat-1', { purpose: 'activation' });
		const retry = registry.loadChatSnapshot('chat-1', { force: true });

		expect(retry).toBe(initial);
		await vi.waitFor(() => expect(attempts).toHaveLength(2));
		expect(attempts[1]?.options.purpose).toBeUndefined();
		attempts[1]?.succeed();
		await expect(initial).resolves.toBe(true);
		registry.destroy();
		cache.flush();
	});

	it('aborts and settles an in-flight snapshot on view replacement', async () => {
		const cache = new ChatTranscriptCache({ limit: 100, persistenceDelayMs: 60_000 });
		const { attempts, loadTranscriptSnapshot } = controlledSnapshotLoader(cache);
		const { registry } = fixture({ cache, loadTranscriptSnapshot });
		seed(cache);
		switchPanel(registry, 'chat-1');
		const pending = registry.loadChatSnapshot('chat-1');

		registry.handleViewReplacement('chat-1');

		expect(attempts[0]?.options.signal?.aborted).toBe(true);
		await expect(pending).resolves.toBe(false);
		registry.destroy();
		cache.flush();
	});

	it.each(Array.from({ length: 11 }, (_, offset) => offset))('fences a retired operation at replacement-page offset %i', async offset => {
		let replacement: Promise<boolean> | undefined;
		const replacementPage = Promise.withResolvers<void>();
		let reads = 0;
		const { cache, registry } = fixture({
			loadTranscriptSnapshot: async (transcript, chatId, options) => {
				reads += 1;
				if (reads > 1) {
					await replacementPage.promise;
					const epoch = transcript.beginSnapshotLoad();
					transcript.setFromPage(chatId, {
						transcriptViewId: 'view-2',
						messages: [message(1)],
						lastOrdinal: 1,
						pageOldestOrdinal: 1,
						pageNewestOrdinal: 1,
						nextBeforeOrdinal: null,
						hasMore: false,
						resendCandidates: [],
					}, epoch);
					return;
				}
				const signal = options.signal;
				if (!signal) throw new Error('Expected an attempt signal');
				await new Promise<void>((_resolve, reject) => {
					signal.addEventListener('abort', () => {
						reject(signal.reason);
						afterMicrotasks((offset % 2) + 1, () => {
							registry.handleViewReplacement(chatId);
							replacement = registry.loadChatSnapshot(chatId, { purpose: 'activation' });
							afterMicrotasks(offset, () => replacementPage.resolve());
						});
					}, { once: true });
				});
			},
		});
		seed(cache);
		switchPanel(registry, 'chat-1');
		const retired = registry.loadChatSnapshot('chat-1');
		registry.invalidateChatSnapshot('chat-1');

		await expect(retired).resolves.toBe(false);
		expect(replacement).toBeDefined();
		expect(reads).toBeLessThanOrEqual(2);
		await expect(replacement).resolves.toBe(true);
		expect(reads).toBe(2);
		const transcript = registry.panel('chat-view:window-left')!.transcript;
		expect(transcript.transcriptViewId).toBe('view-2');
		expect(transcript.loadStatus).toBe('loaded');
		expect(transcript.loadError).toBeNull();
		registry.destroy();
		cache.flush();
	});

	it('cancels an in-flight snapshot when its chat is removed', async () => {
		const cache = new ChatTranscriptCache({ limit: 100, persistenceDelayMs: 60_000 });
		const { attempts, loadTranscriptSnapshot } = controlledSnapshotLoader(cache);
		const { registry } = fixture({ cache, loadTranscriptSnapshot });
		seed(cache);
		switchPanel(registry, 'chat-1');
		const pending = registry.loadChatSnapshot('chat-1');

		registry.removeChat('chat-1');

		expect(attempts[0]?.options.signal?.aborted).toBe(true);
		await expect(pending).resolves.toBe(false);
		registry.destroy();
		cache.flush();
	});

	it('refreshes a stale sibling after replay satisfies the pending load', async () => {
		const cache = new ChatTranscriptCache({ limit: 100, persistenceDelayMs: 60_000 });
		const { loadTranscriptSnapshot } = controlledSnapshotLoader(cache);
		const { registry } = fixture({ cache, loadTranscriptSnapshot });
		const rows = Array.from({ length: 5 }, (_, index) => message(index + 1));
		cache.replace('chat-1', 'view-1', rows, 5, null);
		const left = presentation('chat-view:window-left', 'chat-1');
		const right = presentation('chat-view:window-right', 'chat-1');
		registry.reconcile([left, right]);
		const stale = registry.panel(right.surfaceId)!.transcript;
		stale.entries = rows.slice(0, 3);
		stale.lastOrdinal = 3;
		stale.loadedThroughOrdinal = 3;
		stale.hasLaterMessages = false;
		stale.loadStatus = 'loaded';
		const replay = registry.beginReconnectReplay('chat-1', 'view-1');
		const pending = registry.loadChatSnapshot('chat-1');
		registry.invalidateChatSnapshot('chat-1');
		await new Promise<void>(resolve => setTimeout(resolve, 0));
		expect(registry.finishReconnectReplay(replay, 'chat-1')).toBe('applied');
		cache.markValidated('chat-1');

		await expect(pending).resolves.toBe(true);

		expect(registry.panel(left.surfaceId)?.transcript.entries.map(entry => entry.ordinal)).toEqual([1, 2, 3, 4, 5]);
		expect(stale.entries.map(entry => entry.ordinal)).toEqual([1, 2, 3, 4, 5]);
		registry.destroy();
		cache.flush();
	});

	it('refreshes a previously attached sibling after an empty replay page advances its head past loaded rows', async () => {
		const cache = new ChatTranscriptCache({ limit: 100, persistenceDelayMs: 60_000 });
		const rows = Array.from({ length: 5 }, (_, index) => message(index + 1));
		let reads = 0;
		const { registry } = fixture({
			cache,
			loadTranscriptSnapshot: async (transcript, chatId, options) => {
				reads += 1;
				if (reads === 1) {
					const epoch = transcript.beginSnapshotLoad();
					transcript.setFromPage(chatId, {
						transcriptViewId: 'view-1',
						messages: rows,
						lastOrdinal: 5,
						pageOldestOrdinal: 1,
						pageNewestOrdinal: 5,
						nextBeforeOrdinal: null,
						hasMore: false,
						resendCandidates: [],
					}, epoch);
					registry.applyCommittedBatch({
						chatId,
						transcriptViewId: 'view-1',
						messages: [message(7)],
						firstOrdinal: 7,
						lastOrdinal: 7,
						resendCandidates: [],
						noticeRevision: 0,
					});
					return;
				}
				const signal = options.signal;
				if (!signal) throw new Error('Expected an attempt signal');
				await new Promise<never>((_resolve, reject) => {
					signal.addEventListener('abort', () => reject(signal.reason), { once: true });
				});
			},
		});
		cache.replace('chat-1', 'view-1', rows.slice(0, 3), 3, null);
		const left = presentation('chat-view:window-left', 'chat-1');
		const right = presentation('chat-view:window-right', 'chat-1');
		registry.reconcile([left, right]);
		const sibling = registry.panel(right.surfaceId)!.transcript;
		expect(sibling.entries.map(entry => entry.ordinal)).toEqual([1, 2, 3]);
		expect(sibling.hasLaterMessages).toBe(false);

		const pending = registry.loadChatSnapshot('chat-1');
		await vi.waitFor(() => expect(reads).toBe(2));
		const replay = registry.beginReconnectReplay('chat-1', 'view-1');
		registry.invalidateChatSnapshot('chat-1');
		await new Promise<void>(resolve => setTimeout(resolve, 0));
		expect(registry.applyReconnectReplayPage(replay, 'chat-1', {
			transcriptViewId: 'view-1',
			messages: [],
			firstOrdinal: 6,
			lastOrdinal: 5,
			resendCandidates: [],
			noticeRevision: 0,
		})).toBe('applied');
		expect(sibling.lastOrdinal).toBe(5);
		expect(sibling.loadedThroughOrdinal).toBe(3);
		expect(sibling.hasLaterMessages).toBe(true);
		expect(registry.finishReconnectReplay(replay, 'chat-1')).toBe('applied');
		cache.markValidated('chat-1');

		await expect(pending).resolves.toBe(true);
		expect(sibling.entries.map(entry => entry.ordinal)).toEqual([1, 2, 3, 4, 5]);
		expect(sibling.hasLaterMessages).toBe(false);
		expect(registry.applyCommittedBatch({
			chatId: 'chat-1',
			transcriptViewId: 'view-1',
			messages: [message(6)],
			firstOrdinal: 6,
			lastOrdinal: 6,
			resendCandidates: [],
			noticeRevision: 0,
		})).toEqual({ kind: 'applied', localRecoverySurfaceIds: [] });
		expect(registry.panel(left.surfaceId)?.transcript.entries.map(entry => entry.ordinal)).toEqual([1, 2, 3, 4, 5, 6]);
		expect(sibling.entries.map(entry => entry.ordinal)).toEqual([1, 2, 3, 4, 5, 6]);
		registry.destroy();
		cache.flush();
	});

	it.each(['succeeds', 'fails'] as const)('falls through to fresh HTTP when a behind attached sibling fails during replay and recovery %s', async recovery => {
		const cache = new ChatTranscriptCache({ limit: 100, persistenceDelayMs: 60_000 });
		const rows = Array.from({ length: 5 }, (_, index) => message(index + 1));
		let reads = 0;
		const { registry } = fixture({
			cache,
			loadTranscriptSnapshot: async (transcript, chatId, options) => {
				reads += 1;
				if (reads === 1 || (reads === 3 && recovery === 'succeeds')) {
					const epoch = transcript.beginSnapshotLoad();
					transcript.setFromPage(chatId, {
						transcriptViewId: 'view-1',
						messages: rows,
						lastOrdinal: 5,
						pageOldestOrdinal: 1,
						pageNewestOrdinal: 5,
						nextBeforeOrdinal: null,
						hasMore: false,
						resendCandidates: [],
					}, epoch);
					if (reads === 1) {
						registry.applyCommittedBatch({
							chatId,
							transcriptViewId: 'view-1',
							messages: [message(7)],
							firstOrdinal: 7,
							lastOrdinal: 7,
							resendCandidates: [],
							noticeRevision: 0,
						});
					}
					return;
				}
				if (reads === 3) {
					const epoch = transcript.beginSnapshotLoad();
					transcript.failSnapshotLoad(chatId, epoch, 'Recovery failed', true);
					throw new Error('Recovery failed');
				}
				const signal = options.signal;
				if (!signal) throw new Error('Expected an attempt signal');
				await new Promise<never>((_resolve, reject) => {
					signal.addEventListener('abort', () => reject(signal.reason), { once: true });
				});
			},
		});
		cache.replace('chat-1', 'view-1', rows.slice(0, 3), 3, null);
		const left = presentation('chat-view:window-left', 'chat-1');
		const right = presentation('chat-view:window-right', 'chat-1');
		registry.reconcile([left, right]);
		const sibling = registry.panel(right.surfaceId)!.transcript;

		const pending = registry.loadChatSnapshot('chat-1');
		await vi.waitFor(() => expect(reads).toBe(2));
		const replay = registry.beginReconnectReplay('chat-1', 'view-1');
		registry.invalidateChatSnapshot('chat-1');
		await new Promise<void>(resolve => setTimeout(resolve, 0));
		const siblingFailure = sibling.beginSnapshotLoad();
		sibling.failSnapshotLoad('chat-1', siblingFailure, 'Post-capture sibling failure', true);
		expect(registry.applyReconnectReplayPage(replay, 'chat-1', {
			transcriptViewId: 'view-1',
			messages: [],
			firstOrdinal: 6,
			lastOrdinal: 5,
			resendCandidates: [],
			noticeRevision: 0,
		})).toBe('applied');
		expect(registry.finishReconnectReplay(replay, 'chat-1')).toBe('applied');
		cache.markValidated('chat-1');

		if (recovery === 'succeeds') {
			await expect(pending).resolves.toBe(true);
			expect(reads).toBe(3);
			expect(sibling.loadStatus).toBe('loaded');
			expect(sibling.loadError).toBeNull();
			expect(sibling.entries.map(entry => entry.ordinal)).toEqual([1, 2, 3, 4, 5]);
		} else {
			await expect(pending).rejects.toThrow('Recovery failed');
			expect(reads).toBe(3);
			expect(sibling.loadStatus).toBe('error');
			expect(sibling.loadError).toBe('Post-capture sibling failure');
		}
		registry.destroy();
		cache.flush();
	});

	it.each(Array.from({ length: 11 }, (_, offset) => offset))('restarts a forced retry after attempt settlement at offset %i', async offset => {
		for (const outcome of ['success', 'failure'] as const) {
			const cache = new ChatTranscriptCache({ limit: 100, persistenceDelayMs: 60_000 });
			const { attempts, loadTranscriptSnapshot } = controlledSnapshotLoader(cache);
			const { registry } = fixture({ cache, loadTranscriptSnapshot });
			seed(cache);
			switchPanel(registry, 'chat-1');
			const initial = registry.loadChatSnapshot('chat-1', { minimumLimit: 1 });
			const initialOutcome = initial.then(
				value => ({ ok: true as const, value }),
				error => ({ ok: false as const, error }),
			);
			let forced: Promise<boolean> | undefined;
			if (outcome === 'success') attempts[0]?.succeed();
			else attempts[0]?.fail(new Error('first attempt failed'));
			afterMicrotasks(offset, () => {
				forced = registry.loadChatSnapshot('chat-1', { minimumLimit: 2, force: true });
			});
			await vi.waitFor(() => expect(attempts).toHaveLength(2));
			attempts[1]?.succeed();

			const initialResult = await initialOutcome;
			expect(forced).toBeDefined();
			expect(attempts[1]?.options.minimumLimit).toBe(2);
			if (forced === initial) expect(initialResult).toEqual({ ok: true, value: true });
			else expect(initialResult.ok).toBe(outcome === 'success');
			await expect(forced).resolves.toBe(true);
			expect(attempts).toHaveLength(2);
			registry.destroy();
			cache.flush();
		}
	});

	it('leaves an in-flight sibling window navigation untouched during replay handoff', async () => {
		const cache = new ChatTranscriptCache({ limit: 100, persistenceDelayMs: 60_000 });
		const { loadTranscriptSnapshot } = controlledSnapshotLoader(cache);
		const { registry } = fixture({ cache, loadTranscriptSnapshot });
		const latestRows = Array.from({ length: 50 }, (_, index) => message(index + 51));
		const initialRows = Array.from({ length: 50 }, (_, index) => message(index + 1));
		cache.replace('chat-1', 'view-1', latestRows, 100, 51);
		const left = presentation('chat-view:window-left', 'chat-1');
		const right = presentation('chat-view:window-right', 'chat-1');
		registry.reconcile([left, right]);
		const sibling = registry.panel(right.surfaceId)!.transcript;
		const pending = registry.loadChatSnapshot('chat-1');
		registry.invalidateChatSnapshot('chat-1');
		const replay = registry.beginReconnectReplay('chat-1', 'view-1');
		const navigationPage = Promise.withResolvers<Awaited<ReturnType<typeof chatsApi.getChatMessages>>>();
		const navigationRead = vi.spyOn(chatsApi, 'getChatMessages').mockReturnValue(navigationPage.promise);
		const navigation = sibling.navigateToWindow('chat-1', 'initial');
		expect(navigationRead).toHaveBeenCalledOnce();
		await new Promise<void>(resolve => setTimeout(resolve, 0));
		expect(registry.applyReconnectReplayPage(replay, 'chat-1', {
			transcriptViewId: 'view-1',
			messages: [message(101)],
			firstOrdinal: 101,
			lastOrdinal: 101,
			resendCandidates: [],
			noticeRevision: 0,
		})).toBe('applied');
		expect(registry.finishReconnectReplay(replay, 'chat-1')).toBe('applied');
		cache.markValidated('chat-1');
		await expect(pending).resolves.toBe(true);
		expect(registry.panel(left.surfaceId)?.transcript.lastOrdinal).toBe(101);
		expect(sibling.lastOrdinal).toBe(100);
		navigationPage.resolve({
			chatId: 'chat-1',
			historyState: { kind: 'complete' },
			transcriptViewId: 'view-1',
			messages: initialRows,
			lastOrdinal: 100,
			pageOldestOrdinal: 1,
			pageNewestOrdinal: 50,
			nextBeforeOrdinal: null,
			hasMore: false,
			limit: 50,
			resendCandidates: [],
		});

		await expect(navigation).resolves.toBe('loaded');
		expect(sibling.entries[0]?.ordinal).toBe(1);
		expect(sibling.lastOrdinal).toBe(101);
		navigationRead.mockRestore();
		registry.destroy();
		cache.flush();
	});

	it('preserves forced demand through regrouping during replay', async () => {
		const cache = new ChatTranscriptCache({ limit: 100, persistenceDelayMs: 60_000 });
		const { attempts, loadTranscriptSnapshot } = controlledSnapshotLoader(cache);
		const { registry } = fixture({ cache, loadTranscriptSnapshot });
		seed(cache);
		switchPanel(registry, 'chat-1');
		const initial = registry.loadChatSnapshot('chat-1', { force: true });
		const replay = registry.beginReconnectReplay('chat-1', 'view-1');

		registry.setCombineMessages(true);
		registry.invalidateChatSnapshot('chat-1');

		await vi.waitFor(() => expect(attempts).toHaveLength(3));
		expect(registry.hasReconnectReplay('chat-1')).toBe(true);
		expect(attempts[1]?.options.signal?.aborted).toBe(true);
		attempts[2]?.succeed();
		await expect(initial).resolves.toBe(true);
		expect(registry.finishReconnectReplay(replay, 'chat-1')).toBe('applied');
		expect(attempts).toHaveLength(3);
		registry.destroy();
		cache.flush();
	});

	it('runs one replacement read on immediate regroup after force', async () => {
		const cache = new ChatTranscriptCache({ limit: 100, persistenceDelayMs: 60_000 });
		const { attempts, loadTranscriptSnapshot } = controlledSnapshotLoader(cache);
		const { registry } = fixture({ cache, loadTranscriptSnapshot });
		seed(cache);
		switchPanel(registry, 'chat-1');
		const initial = registry.loadChatSnapshot('chat-1', { force: true });

		registry.setCombineMessages(true);

		await vi.waitFor(() => expect(attempts).toHaveLength(2));
		attempts[1]?.succeed();
		await expect(initial).resolves.toBe(true);
		expect(attempts).toHaveLength(2);
		expect(cache.readAppliedCursor('chat-1')?.stale).toBe(false);
		registry.destroy();
		cache.flush();
	});

	it('replaces a destroyed loader before checking replay demand', async () => {
		const cache = new ChatTranscriptCache({ limit: 100, persistenceDelayMs: 60_000 });
		const { attempts, loadTranscriptSnapshot } = controlledSnapshotLoader(cache);
		const { registry } = fixture({ cache, loadTranscriptSnapshot });
		cache.replace('chat-1', 'view-1', [message(1)], 1, null);
		const left = presentation('chat-view:window-left', 'chat-1');
		const right = presentation('chat-view:window-right', 'chat-1');
		registry.reconcile([left, right]);
		const replay = registry.beginReconnectReplay('chat-1', 'view-1');
		const pending = registry.loadChatSnapshot('chat-1', { minimumLimit: 1 });
		registry.invalidateChatSnapshot('chat-1');
		await new Promise<void>(resolve => setTimeout(resolve, 0));
		registry.reconcile([right]);
		const rightTranscript = registry.panel(right.surfaceId)!.transcript;
		const failure = rightTranscript.beginSnapshotLoad();
		rightTranscript.failSnapshotLoad('chat-1', failure, 'Malformed history', false);

		expect(registry.finishReconnectReplay(replay, 'chat-1')).toBe('applied');
		cache.markValidated('chat-1');
		await vi.waitFor(() => expect(attempts).toHaveLength(2));
		attempts[1]?.succeed();

		await expect(pending).resolves.toBe(true);
		expect(registry.panel(right.surfaceId)?.transcript.loadStatus).toBe('loaded');
		registry.destroy();
		cache.flush();
	});

	it('aborts an invalidated activation and refreshes its shared waiters with an ordinary read', async () => {
		const cache = new ChatTranscriptCache({ limit: 100, persistenceDelayMs: 60_000 });
		const { attempts, loadTranscriptSnapshot } = controlledSnapshotLoader(cache);
		const { registry } = fixture({ cache, loadTranscriptSnapshot });
		seed(cache);
		switchPanel(registry, 'chat-1');
		const initial = registry.loadChatSnapshot('chat-1', { minimumLimit: 1, purpose: 'activation' });

		registry.invalidateChatSnapshot('chat-1');
		const stronger = registry.loadChatSnapshot('chat-1', { minimumLimit: 2 });

		expect(stronger).not.toBe(initial);
		expect(attempts[0]?.options.signal?.aborted).toBe(true);
		await vi.waitFor(() => expect(attempts).toHaveLength(2));
		expect(attempts[1]?.options.minimumLimit).toBe(1);
		expect(attempts[1]?.options.purpose).toBeUndefined();
		attempts[1]?.succeed();
		await expect(initial).resolves.toBe(true);
		await vi.waitFor(() => expect(attempts).toHaveLength(3));
		expect(attempts[2]?.options.minimumLimit).toBe(2);
		expect(attempts[2]?.options.purpose).toBeUndefined();
		attempts[2]?.succeed();

		await expect(stronger).resolves.toBe(true);
		registry.destroy();
		cache.flush();
	});

	it.each(['force', 'invalidate'] as const)('preserves buffered live commits through a real $name snapshot retry', async operation => {
		const { cache, registry } = fixture();
		seed(cache);
		switchPanel(registry, 'chat-1');
		const pendingRead = abortablePendingRead({
			chatId: 'chat-1',
			historyState: { kind: 'complete' as const },
			transcriptViewId: 'view-1',
			messages: [message(1)],
			lastOrdinal: 1,
			pageOldestOrdinal: 1,
			pageNewestOrdinal: 1,
			nextBeforeOrdinal: null,
			hasMore: false,
			limit: 50,
			resendCandidates: [],
		});
		const read = vi.spyOn(chatsApi, 'getChatMessages').mockImplementation((_request, options) => pendingRead(options));
		try {
			const pending = registry.loadChatSnapshot('chat-1', { purpose: 'activation' });
			registry.applyCommittedBatch({
				chatId: 'chat-1',
				transcriptViewId: 'view-1',
				messages: [message(2)],
				firstOrdinal: 2,
				lastOrdinal: 2,
				resendCandidates: [],
				noticeRevision: 0,
			});
			if (operation === 'force') {
				expect(registry.loadChatSnapshot('chat-1', { purpose: 'activation', force: true })).toBe(pending);
			} else {
				registry.invalidateChatSnapshot('chat-1');
			}

			await expect(pending).resolves.toBe(true);
			expect(read).toHaveBeenCalledTimes(2);
			expect(read.mock.calls[1]?.[0].purpose).toBe(operation === 'force' ? 'activation' : undefined);
			const transcript = registry.panel('chat-view:window-left')!.transcript;
			expect(transcript.entries.map(entry => entry.ordinal)).toEqual([1, 2]);
			expect(transcript.loadStatus).toBe('loaded');
			expect(transcript.loadError).toBeNull();
			expect(cache.readAppliedCursor('chat-1')?.stale).toBe(false);
		} finally {
			read.mockRestore();
			registry.destroy();
			cache.flush();
		}
	});

	it('keeps stronger chained demand when the earlier attempt rejects', async () => {
		const cache = new ChatTranscriptCache({ limit: 100, persistenceDelayMs: 60_000 });
		const { attempts, loadTranscriptSnapshot } = controlledSnapshotLoader(cache);
		const { registry } = fixture({ cache, loadTranscriptSnapshot });
		seed(cache);
		switchPanel(registry, 'chat-1');
		const initial = registry.loadChatSnapshot('chat-1', { minimumLimit: 1 });
		const stronger = registry.loadChatSnapshot('chat-1', { minimumLimit: 2, purpose: 'activation' });

		expect(stronger).not.toBe(initial);
		expect(attempts[0]?.options.signal?.aborted).toBe(false);
		const earlierRejection = expect(initial).rejects.toThrow('earlier attempt failed');
		attempts[0]?.fail(new Error('earlier attempt failed'));
		await earlierRejection;
		await vi.waitFor(() => expect(attempts).toHaveLength(2));
		expect(attempts[1]?.options.minimumLimit).toBe(2);
		expect(attempts[1]?.options.purpose).toBe('activation');
		attempts[1]?.succeed();

		await expect(stronger).resolves.toBe(true);
		registry.destroy();
		cache.flush();
	});

	it('publishes snapshot resend candidates without cache hydration clearing them', async () => {
		const loadTranscriptSnapshot = vi.fn(async (transcript, chatId: string) => {
			const epoch = transcript.beginSnapshotLoad();
			transcript.setFromPage(
				chatId,
				{
					transcriptViewId: 'view-1',
					messages: [message(1)],
					lastOrdinal: 1,
					pageOldestOrdinal: 1,
					pageNewestOrdinal: 1,
					nextBeforeOrdinal: null,
					hasMore: false,
					resendCandidates: [candidate(1)],
				},
				epoch,
			);
		});
		const { cache, registry } = fixture({ loadTranscriptSnapshot });

		registry.reconcile([
			presentation('chat-view:window-left', 'chat-1'),
			presentation('chat-view:window-right', 'chat-1'),
		]);

		await vi.waitFor(() => {
			expect(loadTranscriptSnapshot).toHaveBeenCalledOnce();
			expect(registry.overlayFor('chat-1')?.resendCandidates).toEqual([candidate(1)]);
			expect(registry.panel('chat-view:window-left')?.transcript.resendCandidates).toEqual([
				candidate(1),
			]);
			expect(registry.panel('chat-view:window-right')?.transcript.resendCandidates).toEqual([
				candidate(1),
			]);
		});
		registry.destroy();
		cache.flush();
	});

	it.each(['peer', 'deferred', 'hidden'])('drains an interrupted %s snapshot when regrouping', async kind => {
		const loadTranscriptSnapshot = vi.fn();
		const { registry, cache } = fixture({ loadTranscriptSnapshot });
		seed(cache);
		const left = presentation('chat-view:window-left', 'chat-1');
		const right = presentation('chat-view:window-right', 'chat-1', kind === 'deferred' ? 'deferred' : 'admitted');
		registry.reconcile(kind === 'peer' ? [left, right] : [right]);
		const panel = registry.panel(right.surfaceId)!;
		const transcript = panel.transcript;
		transcript.beginSnapshotLoad();
		if (kind === 'hidden') panel.prepareForHide();
		const append = (ordinal: number) => registry.applyCommittedBatch({
			chatId: 'chat-1', transcriptViewId: 'view-1', messages: [message(ordinal)],
			firstOrdinal: ordinal, lastOrdinal: ordinal, resendCandidates: [], noticeRevision: 0,
		});
		append(2);
		registry.setCombineMessages(true);
		expect(transcript.isLoadingMessages).toBe(false);
		expect(transcript.lastOrdinal).toBe(2);
		expect(loadTranscriptSnapshot).toHaveBeenCalledTimes(kind === 'peer' ? 1 : 0);
		if (kind !== 'peer') expect(cache.readAppliedCursor('chat-1')?.stale).toBe(true);
		append(3);
		expect(transcript.lastOrdinal).toBe(3);
		await Promise.resolve();
		registry.destroy();
		cache.flush();
	});

	it('keeps a required refresh when regrouping an invalidated snapshot', async () => {
		const held = Promise.withResolvers<void>();
		const requests: ChatLoadMessagesOptions[] = [];
		const { registry, cache } = fixture({
			loadTranscriptSnapshot: async (transcript, chatId, options) => {
				requests.push(options);
				if (requests.length === 1) return held.promise;
				seed(transcript.transcriptCache, chatId);
				transcript.installCachedSnapshot(chatId);
			},
		});
		seed(cache);
		switchPanel(registry, 'chat-1');
		const load = registry.loadChatSnapshot('chat-1', { purpose: 'activation' });
		registry.invalidateChatSnapshot('chat-1');
		registry.setCombineMessages(true);
		await expect(load).resolves.toBe(true);
		expect(requests.map(request => request.purpose)).toEqual(['activation', undefined, undefined]);
		held.resolve();
		registry.destroy();
		cache.flush();
	});

	it('drains live rows after regrouping mid-replay', () => {
		const { registry, cache } = fixture();
		seed(cache);
		switchPanel(registry, 'chat-1');
		const batch = (ordinal: number) => ({
			transcriptViewId: 'view-1', messages: [message(ordinal)], firstOrdinal: ordinal,
			lastOrdinal: ordinal, resendCandidates: [], noticeRevision: 0,
		});
		const token = registry.beginReconnectReplay('chat-1', 'view-1');
		registry.applyCommittedBatch({ chatId: 'chat-1', ...batch(3) });
		registry.setCombineMessages(true);
		expect(registry.applyReconnectReplayPage(token, 'chat-1', batch(2))).toBe('applied');
		expect(registry.finishReconnectReplay(token, 'chat-1')).toBe('applied');
		expect(registry.panelsForChat('chat-1')[0]!.transcript.entries.map(entry => entry.ordinal)).toEqual([1, 2, 3]);
		registry.destroy();
		cache.flush();
	});

	it('shares selected-chat revalidation with duplicate-panel restoration', async () => {
		const loading = Promise.withResolvers<void>();
		const loadTranscriptSnapshot = vi.fn(
			async (transcript, chatId: string, _options: ChatLoadMessagesOptions) => {
				await loading.promise;
				transcript.transcriptCache.replace(chatId, 'view-2', [message(2)], 2, null);
				transcript.installCachedSnapshot(chatId);
			},
		);
		const { cache, registry } = fixture({ loadTranscriptSnapshot });
		cache.replace(
			'chat-1',
			'view-1',
			Array.from({ length: 100 }, (_, index) => message(index + 1)),
			100,
			null,
		);
		cache.markStale('chat-1');
		registry.reconcile([
			presentation('chat-view:window-left', 'chat-1'),
			presentation('chat-view:window-right', 'chat-1'),
		]);
		const selected = new CurrentConversationPanelTranscript({
			panels: registry,
			getSelectedChatId: () => 'chat-1',
		});
		const selectedLoad = selected.loadMessages('chat-1', {
			minimumLimit: 100,
			purpose: 'activation',
		});

		await vi.waitFor(() => expect(loadTranscriptSnapshot).toHaveBeenCalledOnce());
		expect(loadTranscriptSnapshot.mock.calls[0]?.[2]).toEqual({
			minimumLimit: 100,
			signal: expect.any(AbortSignal),
		});
		loading.resolve();
		await expect(selectedLoad).resolves.toHaveLength(1);
		expect(loadTranscriptSnapshot).toHaveBeenCalledTimes(2);
		expect(loadTranscriptSnapshot.mock.calls[1]?.[2]).toEqual({
			minimumLimit: 100,
			purpose: 'activation',
			signal: expect.any(AbortSignal),
		});

		expect(registry.panel('chat-view:window-left')?.transcript.transcriptViewId).toBe('view-2');
		expect(registry.panel('chat-view:window-right')?.transcript.transcriptViewId).toBe('view-2');
		registry.destroy();
		cache.flush();
	});

	it('exposes revision-scoped notice clearing for the selected chat', () => {
		const { registry, overlays } = fixture({ getSelectedChatId: () => 'chat-1' });
		const selected = new CurrentConversationPanelTranscript({
			panels: registry,
			getSelectedChatId: () => 'chat-1',
		});

		selected.appendLocalNotice('progress', 'Forking chat...');
		expect(selected.noticeRevisionForChat('chat-1')).toBe(1);
		selected.appendLocalNotice('error', 'Failed to fork chat: unavailable');

		selected.clearLocalNoticesForChat('chat-1', 1);

		expect(overlays.forChat('chat-1').notices.map((notice) => notice.content)).toEqual([
			'Failed to fork chat: unavailable',
		]);

		selected.clearLocalNoticesForChat('chat-1');

		expect(overlays.forChat('chat-1').notices).toEqual([]);
	});

	it('keeps a notice appended for chat 1 after switching to chat 2 and back', () => {
		let selectedChatId: string | null = 'chat-1';
		const { cache, registry } = fixture({ getSelectedChatId: () => selectedChatId });
		seed(cache, 'chat-1');
		seed(cache, 'chat-2');
		const selected = new CurrentConversationPanelTranscript({
			panels: registry,
			getSelectedChatId: () => selectedChatId,
		});
		switchPanel(registry, 'chat-1');
		expect(registry.panel('chat-view:window-left')?.chatId).toBe('chat-1');

		selectedChatId = 'chat-2';
		switchPanel(registry, 'chat-2');
		expect(registry.panel('chat-view:window-left')?.chatId).toBe('chat-2');

		selected.appendLocalNoticeForChat('chat-1', 'info', 'Added tags: urgent.');

		expect(registry.panel('chat-view:window-left')?.transcript.visibleRows).not.toContainEqual(
			expect.objectContaining({ kind: 'local-notice', content: 'Added tags: urgent.' }),
		);

		selectedChatId = 'chat-1';
		switchPanel(registry, 'chat-1');

		const restored = registry.panel('chat-view:window-left')?.transcript;
		if (!restored) throw new Error('Expected restored transcript');
		expect(restored.visibleRows.filter((row) => row.kind === 'local-notice')).toEqual([
			expect.objectContaining({
				kind: 'local-notice',
				noticeType: 'info',
				content: 'Added tags: urgent.',
			}),
		]);
		registry.destroy();
		cache.flush();
	});

	it('retains rendered rows until a replacement snapshot installs atomically', async () => {
		const replacement = Promise.withResolvers<void>();
		const loadTranscriptSnapshot = vi.fn(async (transcript, chatId: string) => {
			await replacement.promise;
			transcript.transcriptCache.replace(chatId, 'view-2', [message(2)], 2, null);
			transcript.installCachedSnapshot(chatId);
		});
		const { cache, registry } = fixture({ loadTranscriptSnapshot });
		seed(cache);
		registry.reconcile([presentation('chat-view:window-left', 'chat-1')]);
		const panel = registry.panel('chat-view:window-left');
		if (!panel) throw new Error('Expected panel');
		registry.handleViewReplacement('chat-1');
		const loading = registry.loadChatSnapshot('chat-1');

		expect(cache.readAppliedCursor('chat-1')?.stale).toBe(true);
		expect(panel.transcript.entries.map((entry) => entry.ordinal)).toEqual([1]);

		replacement.resolve();
		await expect(loading).resolves.toBe(true);
		expect(panel.transcript.transcriptViewId).toBe('view-2');
		expect(panel.transcript.entries.map((entry) => entry.ordinal)).toEqual([2]);
		registry.destroy();
		cache.flush();
	});

	it('preserves an expanded duplicate surface while installing a shared latest snapshot', async () => {
		const { cache, registry } = fixture();
		cache.replace(
			'chat-1',
			'view-1',
			Array.from({ length: 100 }, (_, index) => message(index + 101)),
			200,
			101,
		);
		registry.reconcile([
			presentation('chat-view:window-left', 'chat-1'),
			presentation('chat-view:window-right', 'chat-1'),
		]);
		const left = registry.panel('chat-view:window-left');
		const right = registry.panel('chat-view:window-right');
		if (!left || !right) throw new Error('Expected duplicate panels');
		const earlierWindow = Array.from({ length: 50 }, (_, index) => message(index + 1));
		right.transcript.entries = earlierWindow;
		right.transcript.transcriptViewId = 'view-1';
		right.transcript.lastOrdinal = 200;
		right.transcript.loadedThroughOrdinal = 50;
		right.transcript.nextBeforeOrdinal = null;
		right.transcript.hasEarlierMessages = false;
		right.transcript.hasLaterMessages = true;
		right.transcript.visibleMessageCount = 37;
		right.transcript.isUserScrolledUp = true;
		right.scroll.setPinnedToBottom(false);
		const preservedEntries = right.transcript.entries;
		vi.spyOn(left.transcript, 'loadMessages').mockImplementation(async () => {
			cache.replace(
				'chat-1',
				'view-1',
				Array.from({ length: 100 }, (_, index) => message(index + 102)),
				201,
				102,
			);
			left.transcript.installCachedSnapshot('chat-1');
			return left.transcript.chatMessages;
		});

		await expect(registry.loadChatSnapshot('chat-1')).resolves.toBe(true);

		expect(right.transcript.entries).toBe(preservedEntries);
		expect(right.transcript.entries.map((item) => item.ordinal)).toEqual(
			Array.from({ length: 50 }, (_, index) => index + 1),
		);
		expect(right.transcript.visibleMessageCount).toBe(37);
		expect(right.transcript.hasLaterMessages).toBe(true);
		expect(right.transcript.isUserScrolledUp).toBe(true);
		expect(right.scroll.isPinnedToBottom).toBe(false);
		cache.flush();
	});

	it('projects selection onto a mounted surface without resetting either duplicate transcript', () => {
		const { cache, registry } = fixture({
			getComposerAnchorSurfaceId: () => 'chat-view:window-right',
			getSelectedChatId: () => 'chat-1',
		});
		seed(cache);
		registry.reconcile([
			presentation('chat-view:window-left', 'chat-1'),
			presentation('chat-view:window-right', 'chat-1'),
		]);
		const left = registry.panel('chat-view:window-left');
		const right = registry.panel('chat-view:window-right');
		if (!left || !right) throw new Error('Expected duplicate panels');
		const leftEntries = [message(1)];
		const rightEntries = Array.from({ length: 150 }, (_, index) => message(index + 1));
		left.transcript.entries = leftEntries;
		right.transcript.entries = rightEntries;
		right.transcript.visibleMessageCount = 121;
		right.transcript.hasLaterMessages = true;
		right.transcript.isUserScrolledUp = true;
		right.scroll.setPinnedToBottom(false);
		const preservedLeftEntries = left.transcript.entries;
		const preservedRightEntries = right.transcript.entries;
		const selected = new CurrentConversationPanelTranscript({
			panels: registry,
			getSelectedChatId: () => 'chat-1',
		});

		expect(selected.hasMountedPresentation('chat-1')).toBe(true);
		expect(selected.activateChat('chat-1')).toBeNull();

		expect(left.transcript.entries).toBe(preservedLeftEntries);
		expect(right.transcript.entries).toBe(preservedRightEntries);
		expect(right.transcript.visibleMessageCount).toBe(121);
		expect(right.transcript.hasLaterMessages).toBe(true);
		expect(right.transcript.isUserScrolledUp).toBe(true);
		expect(right.scroll.isPinnedToBottom).toBe(false);
		cache.flush();
	});

	it('recognizes a rendered target during the pointerdown-to-anchor mismatch', () => {
		const { cache, registry } = fixture({
			getComposerAnchorSurfaceId: () => 'chat-view:window-left',
			getSelectedChatId: () => 'chat-2',
		});
		seed(cache, 'chat-1');
		seed(cache, 'chat-2');
		registry.reconcile([
			presentation('chat-view:window-left', 'chat-1'),
			presentation('chat-view:window-right', 'chat-2'),
		]);
		const selected = new CurrentConversationPanelTranscript({
			panels: registry,
			getSelectedChatId: () => 'chat-2',
		});

		expect(selected.hasMountedPresentation('chat-2')).toBe(true);
		expect(selected.activateChat('chat-2')).toEqual({ count: 1, stale: false });
		expect(registry.panel('chat-view:window-right')?.transcript.entries).toHaveLength(1);
		cache.flush();
	});

	it('uses generation-checked presentation disposal and captures the current port', () => {
		const { cache, registry } = fixture();
		seed(cache);
		registry.reconcile([presentation('chat-view:window-left', 'chat-1')]);
		const panel = registry.panel('chat-view:window-left');
		if (!panel) throw new Error('Expected panel');
		const oldPort = port({ kind: 'end' });
		const currentTarget = {
			kind: 'row' as const,
			transcriptViewId: 'view-1',
			ordinal: 1,
			viewportOffset: 12,
		};
		const disposeOld = panel.attachPresentation(oldPort);
		panel.attachPresentation(port(currentTarget));

		disposeOld();

		expect(panel.prepareForHide()).toEqual(currentTarget);
		expect(oldPort.closeTransients).not.toHaveBeenCalled();
		cache.flush();
	});

	it('does not restore a discarded optimistic input when its reply arrives', () => {
		const { cache, registry } = fixture();
		seed(cache);
		registry.reconcile([presentation('chat-view:window-left', 'chat-1')]);
		const selected = new CurrentConversationPanelTranscript({
			panels: registry,
			getSelectedChatId: () => 'chat-1',
		});
		selected.upsertOptimisticUserInput({
			chatId: 'chat-1',
			clientMessageId: 'input-1',
			content: 'pending',
			createdAt: '2026-08-30T00:00:00.000Z',
			delivery: 'pending',
		});
		registry.resetForViewReplacement('chat-1', 'view-1');
		selected.discardChat('chat-1');
		selected.markOptimisticUserInputDelivered('chat-1', 'input-1');

		expect(registry.overlayFor('chat-1')?.optimisticInputs).toEqual([]);
		registry.destroy();
		cache.flush();
	});

	it('does not restore an optimistic input when its reply arrives after its echo', () => {
		const { cache, registry } = fixture();
		seed(cache);
		registry.reconcile([presentation('chat-view:window-left', 'chat-1')]);
		const selected = new CurrentConversationPanelTranscript({
			panels: registry,
			getSelectedChatId: () => 'chat-1',
		});
		selected.upsertOptimisticUserInput({
			chatId: 'chat-1',
			clientMessageId: 'input-1',
			content: 'pending',
			createdAt: '2026-08-30T00:00:00.000Z',
			delivery: 'pending',
		});
		selected.applyMessages(
			'chat-1',
			'view-1',
			[
				{
					ordinal: 2,
					message: new UserMessage('2026-08-30T00:00:01.000Z', 'pending', undefined, {
						clientMessageId: 'input-1',
					}),
				},
			],
			2,
			2,
		);
		selected.markOptimisticUserInputDelivered('chat-1', 'input-1');

		expect(registry.overlayFor('chat-1')?.optimisticInputs).toEqual([]);
		registry.destroy();
		cache.flush();
	});

	it.each(['current', 'other'] as const)('only retires buffered echoes from the current transcript view (%s)', view => {
		const { cache, registry } = fixture();
		seed(cache);
		registry.reconcile([presentation('chat-view:window-left', 'chat-1')]);
		const transcriptViewId = view === 'current' ? 'view-1' : 'other-view';
		registry.upsertOptimisticInput('chat-1', { chatId: 'chat-1', clientMessageId: 'input', content: 'guidance',
			createdAt: '2026-08-30T00:00:00.000Z', delivery: 'pending', placement: 'live-tail' });
		registry.replaceResendCandidates('chat-1', [candidate(1)]);
		const replay = registry.beginReconnectReplay('chat-1', transcriptViewId);
		try {
			registry.applyCommittedBatch({ chatId: 'chat-1', transcriptViewId, firstOrdinal: 2, lastOrdinal: 2,
				messages: [{ ordinal: 2, message: new UserMessage('2026-08-30T00:00:01.000Z', 'guidance', undefined,
					{ clientMessageId: 'input' }) }], resendCandidates: [candidate(2)], noticeRevision: 0 });
			expect(registry.overlayFor('chat-1')?.optimisticInputs).toHaveLength(view === 'current' ? 0 : 1);
			expect(registry.overlayFor('chat-1')?.resendCandidates).toEqual([candidate(1)]);
			expect(cache.readAppliedCursor('chat-1')).toMatchObject({ transcriptViewId: 'view-1', lastOrdinal: 1 });
		} finally {
			registry.abortReconnectReplay(replay, 'chat-1');
			registry.destroy();
			cache.flush();
		}
	});

	it.each([false, true])(
		'retires a departed steer without fetching or changing cache freshness (echo: %s)', echo => {
			const loadTranscriptSnapshot = vi.fn(async () => {});
			const { cache, registry, overlays } = fixture({ loadTranscriptSnapshot });
			const chatId = 'chat-1', timestamp = '2026-08-30T00:00:00.000Z';
			const panel = mountAttachedPanel(cache, registry, presentation('chat-view:window-left', chatId));
			panel.installInitialSnapshot();
			const control = emptyChatExecutionControlState('server');
			control.queue.entries = [{ id: 'entry', kind: 'steer', attachments: [], content: 'guidance', revision: 1,
				createdAt: timestamp, updatedAt: timestamp }];
			registry.upsertOptimisticInput(chatId, { chatId, clientMessageId: 'own', content: 'guidance', createdAt: timestamp,
				delivery: 'pending', placement: 'live-tail' });
			registry.reconcileQueuedSteers(chatId, control, {
				entryId: 'entry', clientMessageId: 'own', serverInstanceId: 'server',
			});
			try {
				control.version++;
				control.queue.entries[0].content = 'edited guidance';
				registry.reconcileQueuedSteers(chatId, control);
				expect(panel.transcript.visibleRows.at(-1)).toMatchObject({ inputStatus: 'waiting-to-steer',
					message: { content: 'edited guidance' } });
				expect(loadTranscriptSnapshot).not.toHaveBeenCalled();
				if (echo) registry.applyCommittedBatch({ chatId, transcriptViewId: 'view-1', firstOrdinal: 2, lastOrdinal: 2,
					messages: [{ ordinal: 2, message: new UserMessage(timestamp, 'edited guidance', undefined, { clientMessageId: 'own' }) }],
					resendCandidates: [], noticeRevision: 0 });
				const cursor = cache.readAppliedCursor(chatId);
				control.version++;
				control.queue.entries = [];
				registry.reconcileQueuedSteers(chatId, control);
				registry.reconcileQueuedSteers(chatId, control);
				expect(overlays.forChat(chatId).optimisticInputs).toEqual([]);
				expect(cache.readAppliedCursor(chatId)).toEqual(cursor);
				expect(cache.readAppliedCursor(chatId)?.stale).toBe(false);
				expect(loadTranscriptSnapshot).not.toHaveBeenCalled();
				expect(panel.transcript.visibleRows.at(-1)?.id).toBe(echo ? 'view-1:2' : 'view-1:1');
			} finally {
				registry.destroy();
				cache.flush();
			}
		},
	);

	it('never restarts an existing snapshot for presentation', async () => {
		const refresh = Promise.withResolvers<void>();
		const loadTranscriptSnapshot = vi.fn(async (transcript: ActiveTranscriptState, chatId: string) => {
			await refresh.promise;
			transcript.setFromPage(chatId, { transcriptViewId: 'view-1', messages: [message(1)], lastOrdinal: 1,
				pageOldestOrdinal: 1, pageNewestOrdinal: 1, nextBeforeOrdinal: null, hasMore: false }, transcript.beginSnapshotLoad());
		});
		const { cache, registry, overlays } = fixture({ loadTranscriptSnapshot });
		const chatId = 'chat-1', timestamp = '2026-08-30T00:00:00.000Z';
		mountAttachedPanel(cache, registry, presentation('chat-view:window-left', chatId)).installInitialSnapshot();
		const load = registry.loadChatSnapshot(chatId);
		try {
			registry.upsertOptimisticInput(chatId, { chatId, clientMessageId: 'steer', content: 'guidance',
				createdAt: timestamp, delivery: 'pending', placement: 'live-tail' });
			registry.markOptimisticInputDelivered(chatId, 'steer');
			expect(loadTranscriptSnapshot).toHaveBeenCalledOnce();
			expect(overlays.forChat(chatId).optimisticInputs).toEqual([]);
			registry.upsertOptimisticInput(chatId, { chatId, clientMessageId: 'ordinary', content: 'next turn',
				createdAt: timestamp, delivery: 'pending' });
			registry.markOptimisticInputDelivered(chatId, 'ordinary');
			expect(overlays.forChat(chatId).optimisticInputs).toHaveLength(1);
			refresh.resolve();
			await load;
			await vi.waitFor(() => expect(overlays.forChat(chatId).optimisticInputs).toMatchObject([
				{ clientMessageId: 'ordinary', delivery: 'delivered' },
			]));
			expect(loadTranscriptSnapshot).toHaveBeenCalledOnce();
		} finally {
			refresh.resolve();
			await load;
			registry.destroy();
			cache.flush();
		}
	});

	it('leaves a panel-owned snapshot load untouched on steer departure', () => {
		const loadTranscriptSnapshot = vi.fn(async () => {});
		const { cache, registry, overlays } = fixture({ loadTranscriptSnapshot });
		const chatId = 'chat-1', timestamp = '2026-08-30T00:00:00.000Z';
		const panel = mountAttachedPanel(cache, registry, presentation('chat-view:window-left', chatId));
		panel.installInitialSnapshot();
		const control = emptyChatExecutionControlState('server');
		control.queue.entries = [{ id: 'entry', kind: 'steer', attachments: [], content: 'guidance', revision: 1,
			createdAt: timestamp, updatedAt: timestamp }];
		registry.upsertOptimisticInput(chatId, { chatId, clientMessageId: 'own', content: 'guidance',
			createdAt: timestamp, delivery: 'pending', placement: 'live-tail' });
		registry.reconcileQueuedSteers(chatId, control, {
			entryId: 'entry', clientMessageId: 'own', serverInstanceId: 'server',
		});
		const cursor = cache.readAppliedCursor(chatId);
		const epoch = panel.transcript.beginSnapshotLoad();
		try {
			expect(panel.transcript.isLoadingMessages).toBe(true);
			control.version++;
			control.queue.entries = [];
			registry.reconcileQueuedSteers(chatId, control);
			expect(loadTranscriptSnapshot).not.toHaveBeenCalled();
			expect(overlays.forChat(chatId).optimisticInputs).toEqual([]);
			expect(cache.readAppliedCursor(chatId)).toEqual(cursor);
			expect(cache.readAppliedCursor(chatId)?.stale).toBe(false);
			expect(panel.transcript.isLoadingMessages).toBe(true);
			expect(panel.transcript.setFromPage(chatId, {
				transcriptViewId: 'view-1', messages: [message(1), message(2)], lastOrdinal: 2,
				pageOldestOrdinal: 1, pageNewestOrdinal: 2, nextBeforeOrdinal: null, hasMore: false,
			}, epoch)).toBe('applied');
			expect(panel.transcript.entries.at(-1)?.ordinal).toBe(2);
		} finally {
			panel.transcript.abortSnapshotLoad(epoch);
			registry.destroy();
			cache.flush();
		}
	});

	it('retires a background departure without fetching or changing cache freshness', () => {
		const loadTranscriptSnapshot = vi.fn(async () => {});
		const { cache, registry, overlays } = fixture({ loadTranscriptSnapshot });
		const chatId = 'chat-1';
		seed(cache, chatId);
		const selected = new CurrentConversationPanelTranscript({ panels: registry, getSelectedChatId: () => 'chat-2' });
		selected.upsertOptimisticUserInput({ chatId, clientMessageId: 'own', content: 'guidance',
			createdAt: '2026-08-30T00:00:00.000Z', delivery: 'pending', placement: 'live-tail' });
		selected.acceptQueuedSteer(chatId, {
			entryId: 'entry', clientMessageId: 'own', serverInstanceId: 'server',
		}, emptyChatExecutionControlState('server'));
		expect(overlays.forChat(chatId).optimisticInputs).toEqual([]);
		expect(loadTranscriptSnapshot).not.toHaveBeenCalled();
		expect(cache.readAppliedCursor(chatId)?.stale).toBe(false);
		expect(overlays.viewFor('chat-2')).toBeNull();
		registry.destroy();
		cache.flush();
	});

	it.each([false, true])('never resurrects a delivered steer after its echo (echo before reply: %s)', echoBeforeReply => {
		const loadTranscriptSnapshot = vi.fn(async () => {});
		const { cache, registry, overlays } = fixture({ loadTranscriptSnapshot });
		const chatId = 'chat-1', timestamp = '2026-08-30T00:00:00.000Z';
		const panel = mountAttachedPanel(cache, registry, presentation('chat-view:window-left', chatId));
		panel.installInitialSnapshot();
		const selected = new CurrentConversationPanelTranscript({ panels: registry, getSelectedChatId: () => 'chat-2' });
		selected.upsertOptimisticUserInput({ chatId, clientMessageId: 'own', content: 'guidance', createdAt: timestamp,
			delivery: 'pending', placement: 'live-tail' });
		const echo = () => selected.applyMessages(chatId, 'view-1', [{ ordinal: 2,
			message: new UserMessage(timestamp, 'guidance', undefined, { clientMessageId: 'own' }) }], 2, 2);
		if (echoBeforeReply) echo();
		selected.markOptimisticUserInputDelivered(chatId, 'own');
		selected.markOptimisticUserInputDelivered(chatId, 'own');
		expect(loadTranscriptSnapshot).not.toHaveBeenCalled();
		if (!echoBeforeReply) echo();
		expect(overlays.forChat(chatId).optimisticInputs).toEqual([]);
		expect(panel.transcript.visibleRows.map(row => row.id)).toEqual(['view-1:1', 'view-1:2']);
		registry.destroy();
		cache.flush();
	});

	it('does not retain an echo globally while another panel is loading', () => {
		const { cache, registry, overlays } = fixture();
		const chatId = 'chat-1', timestamp = '2026-08-30T00:00:00.000Z';
		seed(cache);
		registry.reconcile([presentation('chat-view:window-left', chatId), presentation('chat-view:window-right', chatId)]);
		const live = registry.panel('chat-view:window-left')!.transcript;
		const loading = registry.panel('chat-view:window-right')!.transcript;
		live.installCachedSnapshot(chatId);
		loading.installCachedSnapshot(chatId);
		registry.upsertOptimisticInput(chatId, { chatId, clientMessageId: 'own', content: 'guidance', createdAt: timestamp,
			delivery: 'pending', placement: 'live-tail' });
		const epoch = loading.beginSnapshotLoad();
		registry.applyCommittedBatch({ chatId, transcriptViewId: 'view-1', firstOrdinal: 2, lastOrdinal: 2,
			noticeRevision: 0, resendCandidates: [],
			messages: [{ ordinal: 2, message: new UserMessage(timestamp, 'guidance', undefined, { clientMessageId: 'own' }) }] });
		expect(overlays.forChat(chatId).optimisticInputs).toEqual([]);
		expect(live.visibleRows.map(row => row.id)).toEqual(['view-1:1', 'view-1:2']);
		expect(loading.visibleRows.map(row => row.id)).toEqual(['view-1:1']);
		loading.setFromPage(chatId, { transcriptViewId: 'view-1', messages: [message(1)], lastOrdinal: 1,
			pageOldestOrdinal: 1, pageNewestOrdinal: 1, nextBeforeOrdinal: null, hasMore: false }, epoch);
		expect(loading.visibleRows.map(row => row.id)).toEqual(['view-1:1', 'view-1:2']);
		registry.destroy();
		cache.flush();
	});

	it.each(['instance loss', 'control removal'] as const)('retires after %s without fetching or retaining authority', change => {
		const loadTranscriptSnapshot = vi.fn(async () => {});
		const { cache, registry, overlays } = fixture({ loadTranscriptSnapshot });
		const ui = new ConversationUiState((chatId, control) => registry.reconcileQueuedSteers(chatId, control));
		const chatId = 'chat-1', timestamp = '2026-08-30T00:00:00.000Z';
		mountAttachedPanel(cache, registry, presentation('chat-view:window-left', chatId)).installInitialSnapshot();
		ui.confirmExecutionControlSocketInstance('server');
		const control = emptyChatExecutionControlState('server');
		control.queue.entries = [{ id: 'entry', kind: 'steer', content: 'guidance', attachments: [], revision: 1,
			createdAt: timestamp, updatedAt: timestamp }];
		registry.upsertOptimisticInput(chatId, { chatId, clientMessageId: 'own', content: 'guidance', createdAt: timestamp,
			delivery: 'pending', placement: 'live-tail' });
		ui.setExecutionControlFromLiveUpdate(chatId, control);
		registry.reconcileQueuedSteers(chatId, ui.getExecutionControl(chatId), {
			clientMessageId: 'own', entryId: 'entry', serverInstanceId: 'server',
		});
		if (change === 'instance loss') ui.confirmExecutionControlSocketInstance('new-server');
		else ui.captureExecutionControlRemoval(chatId)();
		expect(overlays.forChat(chatId).optimisticInputs).toEqual([]);
		expect(loadTranscriptSnapshot).not.toHaveBeenCalled();
		expect(cache.readAppliedCursor(chatId)?.stale).toBe(false);
		registry.destroy();
		cache.flush();
	});

	it.each(['replacement', 'new submission', 'deletion'] as const)('preserves newer presentation across an ordinary snapshot and %s', async change => {
		const refresh = Promise.withResolvers<void>();
		const { cache, registry, overlays } = fixture({ loadTranscriptSnapshot: () => refresh.promise });
		const chatId = 'chat-1', timestamp = '2026-08-30T00:00:00.000Z';
		mountAttachedPanel(cache, registry, presentation('chat-view:window-left', chatId)).installInitialSnapshot();
		const original = { chatId, clientMessageId: 'own', content: 'guidance', createdAt: timestamp,
			delivery: 'pending' as const, placement: 'live-tail' as const };
		registry.upsertOptimisticInput(chatId, original);
		registry.markOptimisticInputDelivered(chatId, 'own');
		const pending = registry.loadChatSnapshot(chatId);
		if (change === 'replacement') {
			registry.captureNativeReload(chatId)({ transcriptViewId: 'view-2', messages: [message(1)], lastOrdinal: 1,
				pageOldestOrdinal: 1, pageNewestOrdinal: 1, nextBeforeOrdinal: null, hasMore: false });
		}
		if (change === 'deletion') registry.removeChat(chatId);
		else registry.upsertOptimisticInput(chatId, { ...original, content: 'new guidance' });
		refresh.resolve();
		await pending;
		expect(overlays.viewFor(chatId)?.optimisticInputs ?? []).toEqual(
			change === 'deletion' ? [] : [{ ...original, content: 'new guidance' }],
		);
		registry.destroy();
		cache.flush();
	});

	it('keeps submitting and acknowledged steers at the live tail while ordinary sends keep their anchors', () => {
		const { cache, registry } = fixture({ loadTranscriptSnapshot: async () => {} });
		const chatId = 'chat-1';
		const timestamp = '2026-08-30T00:00:00.000Z';
		const panel = mountAttachedPanel(cache, registry, presentation('chat-view:window-left', chatId));
		panel.installInitialSnapshot();
		const control = emptyChatExecutionControlState('instance');
		control.queue.pause = { kind: 'manual', id: 'pause', pausedAt: timestamp };
		registry.upsertOptimisticInput(chatId, {
			chatId, clientMessageId: 'first', content: 'first', createdAt: timestamp,
			delivery: 'pending', placement: 'live-tail',
		});
		control.queue.entries.push({
			kind: 'steer', id: 'first', content: 'first', revision: 1,
			attachments: [], createdAt: timestamp, updatedAt: timestamp,
		});
		registry.reconcileQueuedSteers(chatId, control, {
			entryId: 'first', clientMessageId: 'first', serverInstanceId: 'instance',
		});
		registry.upsertOptimisticInput(chatId, {
			chatId, clientMessageId: 'second', content: 'second', createdAt: timestamp,
			delivery: 'pending', placement: 'live-tail',
		});
		registry.upsertOptimisticInput(chatId, {
			chatId, clientMessageId: 'in-flight', content: 'in-flight', createdAt: timestamp, delivery: 'pending',
		});
		const rowIds = () => panel.transcript.visibleRows.map(row => row.id);
		expect(rowIds()).toEqual(['view-1:1', 'optimistic:first', 'optimistic:second', 'optimistic:in-flight']);
		registry.applyCommittedBatch({ chatId, transcriptViewId: 'view-1', firstOrdinal: 2, lastOrdinal: 3,
			messages: [message(2), message(3)], resendCandidates: [], noticeRevision: 0 });
		expect(rowIds()).toEqual(['view-1:1', 'optimistic:in-flight', 'view-1:2', 'view-1:3', 'optimistic:first', 'optimistic:second']);
		const messages = Array.from({ length: 102 }, (_, i) => message(i + 4));
		registry.applyCommittedBatch({ chatId, transcriptViewId: 'view-1', firstOrdinal: 4, lastOrdinal: 105,
			messages, resendCandidates: [], noticeRevision: 0 });
		expect(panel.transcript.visibleRows.slice(-2)).toMatchObject([
			{ id: 'optimistic:first', inputStatus: 'waiting-to-steer' }, { id: 'optimistic:second', inputStatus: 'sending' },
		]);
		registry.markOptimisticInputDelivered(chatId, 'second');
		expect(rowIds().at(-1)).toBe('optimistic:first');
		registry.destroy();
		cache.flush();
	});

	it('captures a panel target before presentation teardown and consumes it on restore', () => {
		const { cache, registry } = fixture();
		seed(cache);
		const visible = [presentation('chat-view:window-left', 'chat-1')];
		registry.reconcile(visible);
		const panel = registry.panel('chat-view:window-left');
		if (!panel) throw new Error('Expected panel');
		const target = {
			kind: 'row' as const,
			transcriptViewId: 'view-1',
			ordinal: 1,
			viewportOffset: -3,
		};
		const detach = panel.attachPresentation(port(target));

		registry.prepareForReconcile([]);
		detach();
		registry.reconcile([]);
		registry.reconcile(visible);

		expect(registry.panel('chat-view:window-left')?.prepareForHide()).toEqual(target);
		cache.flush();
	});

	it.each([
		{ retain: false, reverse: false },
		{ retain: false, reverse: true },
		{ retain: true, reverse: false },
		{ retain: true, reverse: true },
	])(
		'exchanges both Chat reading targets and active intervals: %j',
		async ({ retain, reverse }) => {
			const { cache, registry } = fixture({ combineMessages: retain });
			const ids = ['chat-view:window-left', 'chat-view:window-right'] as const;
			cache.replace('chat-1', 'view-1', [message(1)], 1, null);
			cache.replace('chat-2', 'view-2', [message(1)], 1, null);
			registry.reconcile(ids.map((id, index) => presentation(id, `chat-${index + 1}`)));
			const originals = ids.map((id, index) => {
				const panel = registry.panel(id)!;
				const target = {
					kind: 'row' as const,
					transcriptViewId: `view-${index + 1}`,
					ordinal: 1,
					viewportOffset: -17 - index * 10,
				};
				panel.attachPresentation(port(target));
				if (retain) {
					registry.applyCommittedBatch({
						chatId: panel.chatId,
						transcriptViewId: target.transcriptViewId,
						messages: Array.from({ length: 4_099 }, (_, offset) => message(offset + 2)),
						firstOrdinal: 2,
						lastOrdinal: 4_100,
						resendCandidates: [],
						noticeRevision: 0,
					});
					panel.transcript.revealAllLoadedMessages();
				}
				return { panel, target };
			});
			const publications = ids.map((id, index) =>
				registry.prepareChatSurfaceTransfer({
					sourceSurfaceId: id,
					destinationSurfaceId: ids[1 - index],
					chatId: originals[index].panel.chatId,
				}),
			);
			for (const publication of publications) publication.publish();
			const visible = ids.map((id, index) => presentation(id, originals[1 - index].panel.chatId));
			if (reverse) visible.reverse();
			registry.prepareForReconcile(visible);
			registry.reconcile(visible);
			for (const [index, id] of ids.entries()) {
				const incoming = originals[1 - index];
				const panel = registry.panel(id)!;
				const jump = vi.spyOn(panel.scroll, 'jumpToMessageRow').mockResolvedValue('completed');
				panel.attachPresentation(port({ kind: 'end' }));
				await vi.waitFor(() =>
					expect(jump).toHaveBeenCalledWith(
						{
							chatId: incoming.panel.chatId,
							transcriptViewId: incoming.target.transcriptViewId,
							rowId: `${incoming.target.transcriptViewId}:1`,
						},
						{ viewportOffset: incoming.target.viewportOffset },
						expect.any(AbortSignal),
					),
				);
				if (retain) {
					expect(panel.transcript).toBe(incoming.panel.transcript);
					expect(panel.transcript.entries).toHaveLength(4_100);
				}
			}
			registry.destroy();
			cache.flush();
		},
	);

	it('preserves pending reading targets across repeated swaps from a hidden source', async () => {
		const { cache, registry } = fixture({ combineMessages: true });
		seed(cache, 'chat-1');
		seed(cache, 'chat-2');
		const left = 'chat-view:window-left';
		const right = 'chat-view:window-right';
		registry.reconcile([presentation(left, 'chat-1'), presentation(right, 'chat-2')]);
		const first = registry.panel(left)!;
		const second = registry.panel(right)!;
		first.attachPresentation(
			port({ kind: 'row', transcriptViewId: 'view-1', ordinal: 1, viewportOffset: -11 }),
		);
		second.attachPresentation(
			port({ kind: 'row', transcriptViewId: 'view-1', ordinal: 1, viewportOffset: -22 }),
		);
		const hidden = [presentation(right, 'chat-2')];
		registry.prepareForReconcile(hidden);
		registry.reconcile(hidden);
		for (const { incoming, outgoing, transcript, viewportOffset } of [
			{
				incoming: 'chat-1',
				outgoing: 'chat-2',
				transcript: first.transcript,
				viewportOffset: -11,
			},
			{
				incoming: 'chat-2',
				outgoing: 'chat-1',
				transcript: second.transcript,
				viewportOffset: -22,
			},
		]) {
			const publications = [
				registry.prepareChatSurfaceTransfer({
					sourceSurfaceId: left,
					destinationSurfaceId: right,
					chatId: incoming,
				}),
				registry.prepareChatSurfaceTransfer({
					sourceSurfaceId: right,
					destinationSurfaceId: left,
					chatId: outgoing,
				}),
			];
			for (const publication of publications) publication.publish();
			const visible = [presentation(right, incoming)];
			registry.prepareForReconcile(visible);
			registry.reconcile(visible);
			const panel = registry.panel(right)!;
			expect(panel.transcript).toBe(transcript);
			const jump = vi.spyOn(panel.scroll, 'jumpToMessageRow').mockResolvedValue('completed');
			panel.attachPresentation(
				port({ kind: 'row', transcriptViewId: 'view-1', ordinal: 1, viewportOffset }),
			);
			await vi.waitFor(() =>
				expect(jump).toHaveBeenCalledWith(
					{ chatId: incoming, transcriptViewId: 'view-1', rowId: 'view-1:1' },
					{ viewportOffset },
					expect.any(AbortSignal),
				),
			);
		}
		registry.reconcile([presentation(left, 'chat-1'), presentation(right, 'chat-2')]);
		expect(registry.panel(left)?.transcript).toBe(first.transcript);
		registry.destroy();
		cache.flush();
	});

	it.each([false, true])(
		'keeps swapped drafts deferred until admission (retention: %s)',
		async (retain) => {
			const loadTranscriptSnapshot = vi.fn(
				async (transcript: ActiveTranscriptState, chatId: string) => {
					transcript.transcriptCache.replace(chatId, `view-${chatId}`, [message(1)], 1, null);
					transcript.installCachedSnapshot(chatId);
				},
			);
			const { cache, registry } = fixture({
				combineMessages: retain,
				loadTranscriptSnapshot,
			});
			const ids = ['chat-view:window-left', 'chat-view:window-right'] as const;
			registry.reconcile(ids.map((id, index) => presentation(id, `chat-${index + 1}`, 'deferred')));
			const publications = ids.map((id, index) =>
				registry.prepareChatSurfaceTransfer({
					sourceSurfaceId: id,
					destinationSurfaceId: ids[1 - index],
					chatId: `chat-${index + 1}`,
				}),
			);
			for (const publication of publications) publication.publish();
			const swapped = ids.map((id, index) => presentation(id, `chat-${2 - index}`, 'deferred'));
			registry.prepareForReconcile(swapped);
			registry.reconcile(swapped);
			for (const item of swapped) {
				expect(registry.panel(item.surfaceId)?.chatId).toBe(item.chatId);
				await expect(registry.loadChatSnapshot(item.chatId)).resolves.toBe(false);
			}
			expect(loadTranscriptSnapshot).not.toHaveBeenCalled();

			registry.reconcile(swapped.map((item) => ({ ...item, snapshotAdmission: 'admitted' })));

			await vi.waitFor(() => {
				expect(loadTranscriptSnapshot).toHaveBeenCalledTimes(2);
				for (const item of swapped) {
					expect(registry.panel(item.surfaceId)?.transcript.transcriptViewId).toBe(
						`view-${item.chatId}`,
					);
					expect(registry.panel(item.surfaceId)?.transcript.entries).toHaveLength(1);
				}
			});
			registry.destroy();
			cache.flush();
		},
	);

	it.each([false, true])(
		'rejects obsolete refreshes before retrying on swapped transcripts (retention: %s)',
		async (retain) => {
			const originalRelease = Promise.withResolvers<void>();
			const retryRelease = Promise.withResolvers<void>();
			const attempts = new Map<string, number>();
			const outcomes: {
				chatId: string;
				result: ReturnType<ActiveTranscriptState['setFromPage']>;
			}[] = [];
			const loadTranscriptSnapshot = vi.fn(
				async (transcript: ActiveTranscriptState, chatId: string) => {
					const attempt = attempts.get(chatId) ?? 0;
					attempts.set(chatId, attempt + 1);
					const epoch = transcript.beginSnapshotLoad();
					await (attempt === 0 ? originalRelease.promise : retryRelease.promise);
					const lastOrdinal = attempt === 0 ? 1 : 151;
					const result = transcript.setFromPage(
						chatId,
						{
							transcriptViewId: `view-${chatId}`,
							messages: Array.from({ length: lastOrdinal }, (_, index) => message(index + 1)),
							lastOrdinal,
							pageOldestOrdinal: 1,
							pageNewestOrdinal: lastOrdinal,
							nextBeforeOrdinal: null,
							hasMore: false,
							resendCandidates: [],
						},
						epoch,
					);
					outcomes.push({ chatId, result });
				},
			);
			const { cache, registry } = fixture({
				combineMessages: retain,
				loadTranscriptSnapshot,
			});
			const ids = ['chat-view:window-left', 'chat-view:window-right'] as const;
			for (const chatId of ['chat-1', 'chat-2']) {
				cache.replace(chatId, `view-${chatId}`, [message(1)], 1, null);
			}
			registry.reconcile(ids.map((id, index) => presentation(id, `chat-${index + 1}`)));
			const originals = ids.map((id) => registry.panel(id)!);
			for (const panel of originals) {
				registry.applyCommittedBatch({
					chatId: panel.chatId,
					transcriptViewId: `view-${panel.chatId}`,
					messages: Array.from({ length: 149 }, (_, index) => message(index + 2)),
					firstOrdinal: 2,
					lastOrdinal: 150,
					resendCandidates: [],
					noticeRevision: 0,
				});
				panel.transcript.revealAllLoadedMessages();
				expect(panel.transcript.entries).toHaveLength(150);
				expect(cache.get(panel.chatId)?.messages).toHaveLength(100);
			}
			const refreshing = Promise.all(
				originals.map((panel) => registry.loadChatSnapshot(panel.chatId, { minimumLimit: 200 })),
			);
			await vi.waitFor(() => expect(loadTranscriptSnapshot).toHaveBeenCalledTimes(2));
			const publications = ids.map((id, index) =>
				registry.prepareChatSurfaceTransfer({
					sourceSurfaceId: id,
					destinationSurfaceId: ids[1 - index],
					chatId: `chat-${index + 1}`,
				}),
			);
			for (const publication of publications) publication.publish();
			const swapped = ids.map((id, index) => presentation(id, `chat-${2 - index}`));
			registry.prepareForReconcile(swapped);
			registry.reconcile(swapped);

			originalRelease.resolve();
			await vi.waitFor(() => expect(loadTranscriptSnapshot).toHaveBeenCalledTimes(4));
			expect(outcomes).toEqual(
				expect.arrayContaining([
					{ chatId: 'chat-1', result: 'stale' },
					{ chatId: 'chat-2', result: 'stale' },
				]),
			);
			expect(outcomes).toHaveLength(2);
			if (retain) {
				for (const [index, item] of swapped.entries()) {
					const transcript = registry.panel(item.surfaceId)!.transcript;
					expect(transcript).toBe(originals[1 - index].transcript);
					expect(transcript.entries).toHaveLength(150);
					expect(transcript.entries[0].ordinal).toBe(1);
				}
			}

			retryRelease.resolve();
			await expect(refreshing).resolves.toEqual([true, true]);
			for (const item of swapped) {
				await vi.waitFor(() => {
					const panel = registry.panel(item.surfaceId)!;
					expect(panel.chatId).toBe(item.chatId);
					expect(panel.transcript.transcriptViewId).toBe(`view-${item.chatId}`);
					expect(panel.transcript.lastOrdinal).toBe(151);
				});
			}
			for (const [index, item] of swapped.entries()) {
				expect(registry.panel(item.surfaceId)).not.toBe(originals[index]);
				registry.applyCommittedBatch({
					chatId: item.chatId,
					transcriptViewId: `view-${item.chatId}`,
					messages: [message(152)],
					firstOrdinal: 152,
					lastOrdinal: 152,
					resendCandidates: [],
					noticeRevision: 0,
				});
				expect(registry.panel(item.surfaceId)?.transcript.lastOrdinal).toBe(152);
				expect(registry.panel(swapped[1 - index].surfaceId)?.transcript.lastOrdinal).toBe(
					index === 0 ? 151 : 152,
				);
			}
			registry.destroy();
			cache.flush();
		},
	);

	it.each([
		{ rollback: 'replacement', chatId: 'chat-1', viewportOffset: -11 },
		{ rollback: 'superseded', chatId: 'chat-2', viewportOffset: -22 },
	])(
		'preserves the correct pending transfer when the $rollback publication rolls back',
		async ({ rollback, chatId, viewportOffset }) => {
			const { cache, registry } = fixture();
			seed(cache, 'chat-1');
			seed(cache, 'chat-2');
			registry.reconcile([
				presentation('chat-view:window-left', 'chat-1'),
				presentation('chat-view:window-right', 'chat-2'),
			]);
			registry
				.panel('chat-view:window-left')!
				.attachPresentation(
					port({ kind: 'row', transcriptViewId: 'view-1', ordinal: 1, viewportOffset: -11 }),
				);
			registry
				.panel('chat-view:window-right')!
				.attachPresentation(
					port({ kind: 'row', transcriptViewId: 'view-1', ordinal: 1, viewportOffset: -22 }),
				);
			const original = registry.prepareChatSurfaceTransfer({
				sourceSurfaceId: 'chat-view:window-left',
				destinationSurfaceId: 'chat-view:window-hidden',
				chatId: 'chat-1',
			});
			original.publish();
			const replacement = registry.prepareChatSurfaceTransfer({
				sourceSurfaceId: 'chat-view:window-right',
				destinationSurfaceId: 'chat-view:window-hidden',
				chatId: 'chat-2',
			});
			replacement.publish();
			if (rollback === 'replacement') replacement.rollback();
			else original.rollback();
			registry.reconcile([presentation('chat-view:window-hidden', chatId)]);
			const panel = registry.panel('chat-view:window-hidden')!;
			const jump = vi.spyOn(panel.scroll, 'jumpToMessageRow').mockResolvedValue('completed');
			panel.attachPresentation(port({ kind: 'end' }));
			await vi.waitFor(() =>
				expect(jump).toHaveBeenCalledWith(
					{ chatId, transcriptViewId: 'view-1', rowId: 'view-1:1' },
					{ viewportOffset },
					expect.any(AbortSignal),
				),
			);
			registry.destroy();
			cache.flush();
		},
	);

	it('continues reconnect replay across a tab move with the draft and reading position intact', async () => {
		const { cache, registry } = fixture({ combineMessages: true });
		seed(cache);
		registry.reconcile([presentation('chat-view:window-main', 'chat-1')]);
		const source = registry.panel('chat-view:window-main');
		if (!source) throw new Error('Expected source panel');
		const target = {
			kind: 'row' as const,
			transcriptViewId: 'view-1',
			ordinal: 1,
			viewportOffset: -17,
		};
		source.attachPresentation(port(target));

		const drafts = new ChatDraftStore();
		const composer = new ComposerState(drafts, { activeChatId: source.chatId });
		composer.inputText = 'unfinished draft';
		const batch = (ordinal: number) => ({
			transcriptViewId: 'view-1',
			messages: [message(ordinal)],
			firstOrdinal: ordinal,
			lastOrdinal: ordinal,
			resendCandidates: [],
			noticeRevision: 0,
		});
		const token = registry.beginReconnectReplay('chat-1', 'view-1');
		expect(registry.applyReconnectReplayPage(token, 'chat-1', batch(2))).toBe('applied');
		const gate = Promise.withResolvers<ReturnType<typeof batch>>();
		const continuation = gate.promise.then((page) =>
			registry.applyReconnectReplayPage(token, 'chat-1', page),
		);
		expect(registry.applyCommittedBatch({ chatId: 'chat-1', ...batch(4) })).toEqual({
			kind: 'applied',
			localRecoverySurfaceIds: [],
		});

		const harness = createPlacementHarness({ initial: canonicalWorkspaceSnapshot() });
		harness.publish([{ type: 'set-window-chat', windowId: 'window-main', chatId: 'chat-1' }]);
		const movement = new WorkspaceTabMovementService({
			...harness.deps,
			cancelPendingWindowPointerInteraction: vi.fn(),
			currentWindowId: () => 'window-main',
		});
		movement.registerChatSurfaceTransferPort(registry);
		await movement.moveToWindow('chat-view:window-main', 'window-files');
		const moved = harness.snapshot.surfaces['chat-view:window-files'];
		if (moved?.type !== 'chat' || !moved.chatId) throw new Error('Expected moved chat');
		switchPanel(registry, moved.chatId, moved.id);
		const destination = registry.panel(moved.id);
		if (!destination) throw new Error('Expected destination panel');
		const jump = vi.spyOn(destination.scroll, 'jumpToMessageRow').mockResolvedValue('completed');
		destination.attachPresentation(port({ kind: 'end' }));

		expect(destination.transcript.entries.map((entry) => entry.ordinal)).toEqual([1, 2]);
		gate.resolve(batch(3));
		expect(await continuation).toBe('applied');
		expect(registry.finishReconnectReplay(token, 'chat-1')).toBe('applied');
		expect(destination.transcript.entries.map((entry) => entry.ordinal)).toEqual([1, 2, 3, 4]);
		expect(cache.readAppliedCursor('chat-1')?.lastOrdinal).toBe(4);
		const restored = new ComposerState(drafts, { activeChatId: destination.chatId });
		expect(restored.inputText).toBe('unfinished draft');
		await vi.waitFor(() => expect(jump).toHaveBeenCalledOnce());
		expect(jump).toHaveBeenCalledWith(
			{
				chatId: 'chat-1',
				transcriptViewId: 'view-1',
				rowId: 'view-1:1',
			},
			{ viewportOffset: -17 },
			expect.any(AbortSignal),
		);
		drafts.destroy();
		registry.destroy();
		cache.flush();
	});

	it('transfers a captured row target when a Chat move rekeys its surface', async () => {
		const { cache, registry } = fixture();
		seed(cache);
		registry.reconcile([presentation('chat-view:window-left', 'chat-1')]);
		const source = registry.panel('chat-view:window-left');
		if (!source) throw new Error('Expected source panel');
		const target = {
			kind: 'row' as const,
			transcriptViewId: 'view-1',
			ordinal: 1,
			viewportOffset: -17,
		};
		source.attachPresentation(port(target));
		const publication = registry.prepareChatSurfaceTransfer({
			sourceSurfaceId: 'chat-view:window-left',
			destinationSurfaceId: 'chat-view:window-right',
			chatId: 'chat-1',
		});

		publication.publish();
		const visible = [presentation('chat-view:window-right', 'chat-1')];
		registry.prepareForReconcile(visible);
		registry.reconcile(visible);
		const destination = registry.panel('chat-view:window-right');
		if (!destination) throw new Error('Expected destination panel');
		const jump = vi.spyOn(destination.scroll, 'jumpToMessageRow').mockResolvedValue('completed');
		destination.attachPresentation(port({ kind: 'end' }));

		await vi.waitFor(() => expect(jump).toHaveBeenCalledOnce());
		expect(jump).toHaveBeenCalledWith(
			{
				chatId: 'chat-1',
				transcriptViewId: 'view-1',
				rowId: 'view-1:1',
			},
			{ viewportOffset: -17 },
			expect.any(AbortSignal),
		);
		registry.destroy();
		cache.flush();
	});

	it('transfers a retained transcript window with its row target when a Chat moves', async () => {
		const { cache, registry } = fixture({ combineMessages: true });
		seed(cache);
		registry.reconcile([presentation('chat-view:window-left', 'chat-1')]);
		const source = registry.panel('chat-view:window-left');
		if (!source) throw new Error('Expected source panel');
		registry.applyCommittedBatch({
			chatId: 'chat-1', transcriptViewId: 'view-1',
			messages: Array.from({ length: 149 }, (_, index) => message(index + 2)),
			firstOrdinal: 2, lastOrdinal: 150, resendCandidates: [], noticeRevision: 0,
		});
		source.transcript.revealAllLoadedMessages();
		const target = {
			kind: 'row' as const,
			transcriptViewId: 'view-1',
			ordinal: 1,
			viewportOffset: -17,
		};
		source.attachPresentation(port(target));
		registry.prepareChatSurfaceTransfer({
			sourceSurfaceId: 'chat-view:window-left',
			destinationSurfaceId: 'chat-view:window-right',
			chatId: 'chat-1',
		}).publish();
		const visible = [presentation('chat-view:window-right', 'chat-1')];
		registry.prepareForReconcile(visible);
		registry.reconcile(visible);
		const destination = registry.panel('chat-view:window-right');
		if (!destination) throw new Error('Expected destination panel');
		const jump = vi.spyOn(destination.scroll, 'jumpToMessageRow').mockResolvedValue('completed');
		destination.attachPresentation(port({ kind: 'end' }));

		await vi.waitFor(() => expect(jump).toHaveBeenCalledOnce());
		expect(destination.transcript).toBe(source.transcript);
		expect(destination.transcript.entries).toHaveLength(150);
		expect(jump).toHaveBeenCalledWith(
			{ chatId: 'chat-1', transcriptViewId: 'view-1', rowId: 'view-1:1' },
			{ viewportOffset: -17 },
			expect.any(AbortSignal),
		);
		registry.destroy();
		cache.flush();
	});

	it('prefers the source window over parked destination state during a Chat move', async () => {
		const { cache, registry } = fixture({ combineMessages: true });
		seed(cache, 'chat-1');
		seed(cache, 'chat-2');
		switchPanel(registry, 'chat-1', 'chat-view:window-right');
		switchPanel(registry, 'chat-2', 'chat-view:window-right');
		registry.reconcile([
			presentation('chat-view:window-left', 'chat-1'),
			presentation('chat-view:window-right', 'chat-2'),
		]);
		const source = registry.panel('chat-view:window-left');
		if (!source) throw new Error('Expected source panel');
		registry.applyCommittedBatch({
			chatId: 'chat-1', transcriptViewId: 'view-1',
			messages: Array.from({ length: 149 }, (_, index) => message(index + 2)),
			firstOrdinal: 2, lastOrdinal: 150, resendCandidates: [], noticeRevision: 0,
		});
		source.transcript.revealAllLoadedMessages();
		const target = {
			kind: 'row' as const, transcriptViewId: 'view-1', ordinal: 1, viewportOffset: -17,
		};
		source.attachPresentation(port(target));
		registry.prepareChatSurfaceTransfer({
			sourceSurfaceId: 'chat-view:window-left',
			destinationSurfaceId: 'chat-view:window-right',
			chatId: 'chat-1',
		}).publish();
		const visible = [presentation('chat-view:window-right', 'chat-1')];
		registry.prepareForReconcile(visible);
		registry.reconcile(visible);
		const destination = registry.panel('chat-view:window-right');
		if (!destination) throw new Error('Expected destination panel');
		const jump = vi.spyOn(destination.scroll, 'jumpToMessageRow').mockResolvedValue('completed');
		destination.attachPresentation(port({ kind: 'end' }));

		await vi.waitFor(() => expect(jump).toHaveBeenCalledOnce());
		expect(destination.transcript).toBe(source.transcript);
		expect(destination.transcript.entries).toHaveLength(150);
		registry.destroy();
		cache.flush();
	});

	it('reserves a large source window before parking the outgoing destination', () => {
		const { cache, registry } = fixture({ combineMessages: true });
		seed(cache, 'chat-1');
		seed(cache, 'chat-2');
		registry.reconcile([
			presentation('chat-view:window-left', 'chat-1'),
			presentation('chat-view:window-right', 'chat-2'),
		]);
		const source = registry.panel('chat-view:window-left');
		if (!source) throw new Error('Expected source panel');
		registry.applyCommittedBatch({
			chatId: 'chat-1', transcriptViewId: 'view-1',
			messages: Array.from({ length: 7_899 }, (_, index) => message(index + 2)),
			firstOrdinal: 2, lastOrdinal: 7_900, resendCandidates: [], noticeRevision: 0,
		});
		registry.applyCommittedBatch({
			chatId: 'chat-2', transcriptViewId: 'view-1',
			messages: Array.from({ length: 199 }, (_, index) => message(index + 2)),
			firstOrdinal: 2, lastOrdinal: 200, resendCandidates: [], noticeRevision: 0,
		});
		source.transcript.revealAllLoadedMessages();
		registry.prepareChatSurfaceTransfer({
			sourceSurfaceId: 'chat-view:window-left',
			destinationSurfaceId: 'chat-view:window-right',
			chatId: 'chat-1',
		}).publish();
		const visible = [presentation('chat-view:window-right', 'chat-1')];
		registry.prepareForReconcile(visible);
		registry.reconcile(visible);

		const destination = registry.panel('chat-view:window-right');
		expect(destination?.transcript).toBe(source.transcript);
		expect(destination?.transcript.entries).toHaveLength(7_900);
		registry.destroy();
		cache.flush();
	});

	it('keeps an existing duplicate destination viewport during a Chat move', () => {
		const { cache, registry } = fixture();
		seed(cache);
		const visible = [
			presentation('chat-view:window-left', 'chat-1'),
			presentation('chat-view:window-right', 'chat-1'),
		];
		registry.reconcile(visible);
		const source = registry.panel('chat-view:window-left');
		const destination = registry.panel('chat-view:window-right');
		if (!source || !destination) throw new Error('Expected duplicate panels');
		source.attachPresentation(
			port({
				kind: 'row',
				transcriptViewId: 'view-1',
				ordinal: 1,
				viewportOffset: -3,
			}),
		);
		const destinationTarget = {
			kind: 'row' as const,
			transcriptViewId: 'view-1',
			ordinal: 1,
			viewportOffset: -31,
		};
		destination.attachPresentation(port(destinationTarget));
		const publication = registry.prepareChatSurfaceTransfer({
			sourceSurfaceId: 'chat-view:window-left',
			destinationSurfaceId: 'chat-view:window-right',
			chatId: 'chat-1',
		});

		publication.publish();
		const remaining = [presentation('chat-view:window-right', 'chat-1')];
		registry.prepareForReconcile(remaining);
		registry.reconcile(remaining);

		expect(registry.panel('chat-view:window-right')).toBe(destination);
		expect(destination.captureRestoreTarget()).toEqual(destinationTarget);
		registry.destroy();
		cache.flush();
	});

	it('discards a rolled-back surface rekey target', async () => {
		const { cache, registry } = fixture();
		seed(cache);
		registry.reconcile([presentation('chat-view:window-left', 'chat-1')]);
		const source = registry.panel('chat-view:window-left');
		if (!source) throw new Error('Expected source panel');
		source.attachPresentation(
			port({
				kind: 'row',
				transcriptViewId: 'view-1',
				ordinal: 1,
				viewportOffset: -17,
			}),
		);
		const publication = registry.prepareChatSurfaceTransfer({
			sourceSurfaceId: 'chat-view:window-left',
			destinationSurfaceId: 'chat-view:window-right',
			chatId: 'chat-1',
		});
		publication.publish();
		publication.rollback();

		const visible = [presentation('chat-view:window-right', 'chat-1')];
		registry.prepareForReconcile(visible);
		registry.reconcile(visible);
		const destination = registry.panel('chat-view:window-right');
		if (!destination) throw new Error('Expected destination panel');
		const jump = vi.spyOn(destination.scroll, 'jumpToMessageRow').mockResolvedValue('completed');
		destination.attachPresentation(port({ kind: 'end' }));
		await Promise.resolve();

		expect(destination.scroll.isPinnedToBottom).toBe(true);
		expect(jump).not.toHaveBeenCalled();
		registry.destroy();
		cache.flush();
	});

	it('restores a detached row at its captured viewport offset', async () => {
		const { cache, registry } = fixture();
		seed(cache);
		registry.reconcile([presentation('chat-view:window-left', 'chat-1')]);
		const panel = registry.panel('chat-view:window-left');
		if (!panel) throw new Error('Expected panel');
		const jump = vi.spyOn(panel.scroll, 'jumpToMessageRow').mockResolvedValue('completed');
		panel.attachPresentation(port({ kind: 'end' }));

		await panel.restore({
			kind: 'row',
			transcriptViewId: 'view-1',
			ordinal: 1,
			viewportOffset: -3,
		});

		expect(jump).toHaveBeenCalledWith(
			{
				chatId: 'chat-1',
				transcriptViewId: 'view-1',
				rowId: 'view-1:1',
			},
			{ viewportOffset: -3 },
			expect.any(AbortSignal),
		);
		cache.flush();
	});

	it('restores a collapsed group summary without requesting exact-member reveal', async () => {
		const { cache, registry } = fixture();
		seed(cache);
		registry.reconcile([presentation('chat-view:window-left', 'chat-1')]);
		const panel = registry.panel('chat-view:window-left');
		if (!panel) throw new Error('Expected panel');
		const jump = vi.spyOn(panel.scroll, 'jumpToMessageRow').mockResolvedValue('completed');
		panel.attachPresentation(port({ kind: 'end' }));
		await panel.restore({
			kind: 'group-summary', transcriptViewId: 'view-1', ordinal: 1, viewportOffset: 9,
		});
		expect(jump).toHaveBeenCalledWith({
			chatId: 'chat-1', transcriptViewId: 'view-1', rowId: 'view-1:1',
		}, { viewportOffset: 9, presentation: 'group-summary' }, expect.any(AbortSignal));
		registry.destroy();
		cache.flush();
	});

	it.each(['hidden', 'moving'] as const)('keeps the reading position of a %s chat valid when tool calls are combined', async (kind) => {
		const { cache, registry } = fixture();
		seed(cache);
		const left = 'chat-view:window-left';
		const right = 'chat-view:window-right';
		registry.reconcile([presentation(left, 'chat-1')]);
		registry.panel(left)!.attachPresentation(
			port({ kind: 'row', transcriptViewId: 'view-1', ordinal: 1, viewportOffset: -11 }),
		);
		if (kind === 'hidden') registry.reconcile([]);
		else {
			registry.prepareChatSurfaceTransfer({
				sourceSurfaceId: left, destinationSurfaceId: right, chatId: 'chat-1',
			}).publish();
		}
		registry.setCombineMessages(true);
		const destination = kind === 'hidden' ? left : right;
		registry.reconcile([presentation(destination, 'chat-1')]);
		const panel = registry.panel(destination)!;
		const jump = vi.spyOn(panel.scroll, 'jumpToMessageRow').mockResolvedValue('completed');
		panel.attachPresentation(port({ kind: 'end' }));
		await vi.waitFor(() => expect(jump).toHaveBeenCalledOnce());
		expect(jump.mock.calls[0]![1]).toEqual({ viewportOffset: -11, presentation: 'regrouped-row' });
		registry.destroy();
		cache.flush();
	});

	it('defers a detached row restore until its presentation attaches', async () => {
		const { cache, registry } = fixture();
		seed(cache);
		registry.reconcile([presentation('chat-view:window-left', 'chat-1')]);
		const panel = registry.panel('chat-view:window-left');
		if (!panel) throw new Error('Expected panel');
		const jump = vi.spyOn(panel.scroll, 'jumpToMessageRow').mockResolvedValue('completed');

		await panel.restore({
			kind: 'row',
			transcriptViewId: 'view-1',
			ordinal: 1,
			viewportOffset: -3,
		});
		expect(jump).not.toHaveBeenCalled();

		panel.attachPresentation(port({ kind: 'end' }));
		await vi.waitFor(() => expect(jump).toHaveBeenCalledOnce());
		expect(jump).toHaveBeenCalledWith(
			{
				chatId: 'chat-1',
				transcriptViewId: 'view-1',
				rowId: 'view-1:1',
			},
			{ viewportOffset: -3 },
			expect.any(AbortSignal),
		);
		cache.flush();
	});

	it.each([
		['unavailable', 'ready', 2],
		['cancelled', 'ready', 1],
		['cancelled', 'reattached', 2],
	] as const)('handles a %s restore when its presentation is %s', async (result, presentationState, expectedSeeks) => {
		const { cache, registry } = fixture();
		seed(cache);
		registry.reconcile([presentation('chat-view:window-left', 'chat-1')]);
		const panel = registry.panel('chat-view:window-left');
		if (!panel) throw new Error('Expected panel');
		const firstJump = Promise.withResolvers<typeof result>();
		const jump = vi
			.spyOn(panel.scroll, 'jumpToMessageRow')
			.mockImplementationOnce(() => firstJump.promise)
			.mockResolvedValueOnce('completed');

		panel.attachPresentation(port({ kind: 'end' }));
		const restore = panel.restore({
			kind: 'row',
			transcriptViewId: 'view-1',
			ordinal: 1,
			viewportOffset: -3,
		});
		await vi.waitFor(() => expect(jump).toHaveBeenCalledOnce());

		if (presentationState === 'reattached') panel.attachPresentation(port({ kind: 'end' }));
		else panel.resumePendingRestore();
		firstJump.resolve(result);
		await restore;
		expect(jump).toHaveBeenCalledTimes(expectedSeeks);
		registry.destroy();
		cache.flush();
	});

	it('drops detached restore targets after their surface is permanently removed', async () => {
		const { cache, registry } = fixture();
		seed(cache);
		const visible = [presentation('chat-view:window-left', 'chat-1')];
		registry.reconcile(visible);
		const first = registry.panel('chat-view:window-left');
		if (!first) throw new Error('Expected panel');
		first.attachPresentation(
			port({
				kind: 'row',
				transcriptViewId: 'view-1',
				ordinal: 1,
				viewportOffset: -3,
			}),
		);

		registry.prepareForReconcile([]);
		registry.reconcile([]);
		registry.pruneRemovedSurfaces(new Set());
		registry.reconcile(visible);
		const restored = registry.panel('chat-view:window-left');
		if (!restored) throw new Error('Expected restored panel');
		const jump = vi.spyOn(restored.scroll, 'jumpToMessageRow').mockResolvedValue('completed');
		restored.attachPresentation(port({ kind: 'end' }));
		await Promise.resolve();

		expect(restored.scroll.isPinnedToBottom).toBe(true);
		expect(jump).not.toHaveBeenCalled();
		registry.destroy();
		cache.flush();
	});
});
