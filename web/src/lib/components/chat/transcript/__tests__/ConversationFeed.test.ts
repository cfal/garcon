import { seedTranscript } from '$lib/chat/transcript/__tests__/transcript-fixture.js';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { tick } from 'svelte';
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';

import ConversationFeedTestHost from './ConversationFeedTestHost.svelte';
import {
	installResizeObserverHarness,
	ResizeObserverHarness,
} from '$lib/components/shared/__tests__/resize-observer-harness.js';
import { RemoteSettingsStore } from '$lib/stores/remote-settings.svelte.js';
import { createLocalSettingsStore } from '$lib/stores/local-settings.svelte.js';
import { makeRemoteSettingsSnapshot } from '$lib/stores/__tests__/remote-settings-snapshot-fixture.js';
import { LOCAL_STORAGE_KEYS } from '$lib/utils/local-persistence.js';
import { createModelCatalogStore } from '$lib/agents/model-catalog-store.svelte.js';
import { createChatSessionsStore } from '$lib/chat/sessions/chat-sessions.svelte.js';
import { FileSessionRegistry } from '$lib/files/sessions/file-session-registry.svelte.js';
import { ActiveTranscriptState } from '$lib/chat/transcript/active-transcript-state.svelte.js';
import type { ConversationViewportPort } from '$lib/chat/transcript/conversation-viewport-port.js';
import { VirtualListController } from '$lib/virt/virtual-list-controller.svelte.js';
import { AssistantMessage, AssistantProgressMessage, BashToolUseMessage, ThinkingMessage, UserMessage } from '$shared/chat-types';
import { ConversationFeedProjectionState } from '../ConversationFeedProjectionState.svelte.js';
import { ConversationFeedRetentionState } from '../ConversationFeedRetentionState.svelte.js';
import { ConversationFeedVirtualController } from '../ConversationFeedVirtualController.svelte.js';
import { ConversationToolGroupState } from '../ConversationToolGroupState.svelte.js';
import { CHAT_FEED_ANNOUNCEMENT_BATCH_MS } from '../conversation-feed-announcer.js';

const disclosureTimestamp = '2026-01-01T00:00:00.000Z';

function disclosureRows(firstOrdinal: number) {
	return [
		{ ordinal: firstOrdinal, message: new BashToolUseMessage(disclosureTimestamp, 'one', 'pwd') },
		{ ordinal: firstOrdinal + 1, message: new BashToolUseMessage(disclosureTimestamp, 'two', 'pwd') },
		{ ordinal: firstOrdinal + 2, message: new ThinkingMessage(disclosureTimestamp, 'Synthetic thinking') },
	];
}

async function showFeedScrollbar(container: HTMLElement): Promise<{
	scrollbar: HTMLElement;
	thumb: HTMLElement;
	viewport: HTMLElement;
}> {
	const root = container.querySelector<HTMLElement>('[data-scroll-area-root]');
	const viewport = container.querySelector<HTMLElement>('[data-chat-scroll-viewport]');
	const content = container.querySelector<HTMLElement>('[data-scroll-area-content]');
	if (!root || !viewport || !content) throw new Error('Expected the feed scroll-area elements');
	Object.defineProperties(viewport, {
		offsetHeight: { configurable: true, value: 720 },
		offsetWidth: { configurable: true, value: 900 },
		scrollHeight: { configurable: true, value: 4_000 },
		scrollWidth: { configurable: true, value: 900 },
	});
	await waitFor(() => {
		expect(
			ResizeObserverHarness.instances.some((observer) => observer.observed.has(viewport)),
		).toBe(true);
		expect(ResizeObserverHarness.instances.some((observer) => observer.observed.has(content))).toBe(
			true,
		);
	});
	for (const observer of ResizeObserverHarness.instances) {
		if (observer.observed.has(viewport)) {
			ResizeObserverHarness.emitFrom(observer, viewport, 900, 720);
		}
		if (observer.observed.has(content)) {
			ResizeObserverHarness.emitFrom(observer, content, 900, 4_000);
		}
	}
	await fireEvent.pointerEnter(root);
	await waitFor(() => {
		expect(container.querySelector('[data-chat-feed-scrollbar]')).not.toBeNull();
		expect(container.querySelector('[data-slot="scroll-area-thumb"]')).not.toBeNull();
	});
	const scrollbar = container.querySelector<HTMLElement>('[data-chat-feed-scrollbar]');
	const thumb = container.querySelector<HTMLElement>('[data-slot="scroll-area-thumb"]');
	if (!scrollbar || !thumb) throw new Error('Expected the feed scrollbar and thumb');
	await tick();
	return { scrollbar, thumb, viewport };
}

describe('ConversationFeed', () => {
	const originalOffsetHeight = Object.getOwnPropertyDescriptor(
		HTMLElement.prototype,
		'offsetHeight',
	);
	const originalClientHeight = Object.getOwnPropertyDescriptor(
		HTMLElement.prototype,
		'clientHeight',
	);

	let restoreResizeObserver: () => void;
	beforeAll(() => {
		restoreResizeObserver = installResizeObserverHarness();
	});
	afterAll(() => restoreResizeObserver());

	beforeEach(() => {
		localStorage.setItem(LOCAL_STORAGE_KEYS.localSettings, JSON.stringify({ combineToolUseMessages: false }));
		vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (
			this: HTMLElement,
		) {
			const itemIndex = Number(this.dataset.index ?? 0);
			const itemHeights = [48, 96, 180, 240];
			const height = this.hasAttribute('data-scroll-area-viewport')
				? 720
				: this.hasAttribute('data-chat-virtual-item')
					? itemHeights[itemIndex % itemHeights.length]
					: 100;
			return {
				x: 0,
				y: 0,
				top: 0,
				left: 0,
				right: 900,
				bottom: height,
				width: 900,
				height,
				toJSON: () => ({}),
			} as DOMRect;
		});
		Object.defineProperty(HTMLElement.prototype, 'offsetHeight', {
			configurable: true,
			get() {
				if (!this.hasAttribute('data-chat-virtual-item')) return 0;
				const itemHeights = [48, 96, 180, 240];
				return itemHeights[Number(this.dataset.index ?? 0) % itemHeights.length];
			},
		});
		Object.defineProperty(HTMLElement.prototype, 'clientHeight', {
			configurable: true,
			get() {
				if (this.hasAttribute('data-chat-scroll-viewport')) return 720;
				return originalClientHeight?.get?.call(this) ?? 0;
			},
		});
	});

	it('does not recenter the sidebar when the message feed receives focus', async () => {
		const { container } = render(ConversationFeedTestHost);
		const viewport = container.querySelector<HTMLElement>('[data-chat-scroll-viewport]');
		if (!viewport) throw new Error('Expected the chat feed viewport');

		await fireEvent.focusIn(viewport);

		expect(screen.getByTestId('sidebar-recenter-request-count').textContent).toBe('0');
	});

	it('retains an individual disclosure through append and resets it on view replacement', async () => {
		const { container } = render(ConversationFeedTestHost, { transcriptScenario: 'thinking-disclosure' });
		const disclosure = await screen.findByRole('button', { name: 'Thinking' });
		expect(disclosure.getAttribute('aria-expanded')).toBe('true');
		await fireEvent.click(disclosure);
		expect(disclosure.getAttribute('aria-expanded')).toBe('false');
		expect(container.querySelector('[data-chat-tool-group]')).toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: 'Append answer' }));
		await screen.findByText('Synthetic appended answer');
		expect(screen.getByRole('button', { name: 'Thinking' })).toBe(disclosure);
		expect(disclosure.getAttribute('aria-expanded')).toBe('false');
		expect(screen.queryByText('Synthetic thinking body')).toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: 'Replace transcript' }));
		await screen.findByText('Synthetic thinking body');
		expect(screen.getByRole('button', { name: 'Thinking' }).getAttribute('aria-expanded')).toBe('true');
		expect(screen.queryByText('Synthetic appended answer')).toBeNull();
	});

	it.each([
		[640, 'group'], [3000, 'group'], [3000, 'thinking'], [3000, 'default'],
	] as const)('does not read unrelated row IDs on append (%i rows, %s)', async (size, mode) => {
		localStorage.setItem(LOCAL_STORAGE_KEYS.localSettings, JSON.stringify({ combineToolUseMessages: true }));
		const transcript = new ActiveTranscriptState(undefined, null, { combineMessages: true });
		const entry = (ordinal: number) => ({ ordinal, message: new AssistantMessage(disclosureTimestamp, 'Synthetic answer ' + ordinal) });
		seedTranscript(transcript, 'chat-1', 'generation-1', disclosureRows(1), {
			lastOrdinal: 3, pageOldestOrdinal: 1, nextBeforeOrdinal: null, hasMore: false,
		});
		const { container, unmount } = render(ConversationFeedTestHost, { transcript });
		try {
			if (mode !== 'default') {
				const button = await screen.findByRole('button', { name: mode === 'group' ? 'Execute 2 commands' : 'Thinking' });
				await fireEvent.click(button);
				expect(button.getAttribute('aria-expanded')).toBe(String(mode === 'group'));
			}
			const more = Array.from({ length: size - 3 }, (_, i) => entry(i + 4));
			expect(transcript.applyMessages('chat-1', 'generation-1', more, 4, size)).toBe('applied');
			await tick();
			expect(transcript.visibleRows).toHaveLength(size);
			const sizer = container.querySelector<HTMLElement>('[data-chat-virtual-sizer]')!;
			const modelCount = Number(sizer.dataset.chatVirtualModelCount);
			const revision = Number(sizer.dataset.chatVirtualDataRevision);
			let reads = 0;
			for (const row of transcript.visibleRows.slice(25, -512)) {
				const id = row.id;
				Object.defineProperty(row, 'id', { configurable: true, get() { reads++; return id; } });
			}
			expect(transcript.applyMessages('chat-1', 'generation-1', [entry(size + 1)], size + 1, size + 1)).toBe('applied');
			await tick();
			expect(Number(sizer.dataset.chatTranscriptEntryCount)).toBe(size + 1);
			expect(Number(sizer.dataset.chatVirtualModelCount)).toBe(modelCount + 1);
			expect(Number(sizer.dataset.chatVirtualDataRevision)).toBe(revision + 1);
			expect(reads).toBe(0);
		} finally {
			unmount();
			transcript.transcriptCache.flush();
		}
	});

	it('keeps the raw feed unchanged until refresh, then combines rows behind an accessible disclosure', async () => {
		const raw = render(ConversationFeedTestHost, { transcriptScenario: 'tool-run' });
		await waitFor(() => expect(raw.container.querySelectorAll('[data-chat-row-id]')).toHaveLength(3));
		await fireEvent.click(screen.getByRole('button', { name: 'Toggle combination' }));
		expect(raw.container.querySelector('[data-chat-tool-group]')).toBeNull();
		expect(raw.container.querySelectorAll('[data-chat-row-id]')).toHaveLength(3);
		raw.unmount();
		const { container } = render(ConversationFeedTestHost, { transcriptScenario: 'tool-run' });
		const group = await screen.findByRole('button', { name: 'Execute 3 commands' });
		expect(group.classList.contains('typography-chat-prose')).toBe(true);
		expect(group.getAttribute('aria-expanded')).toBe('false');
		expect(group.hasAttribute('aria-controls')).toBe(false);
		expect(group.firstElementChild?.querySelector('svg')).not.toBeNull();
		expect(container.querySelectorAll('[data-chat-row-id]')).toHaveLength(0);
		await fireEvent.click(group);
		await waitFor(() => expect(container.querySelectorAll('[data-chat-row-id]')).toHaveLength(3));
		expect(group.getAttribute('aria-expanded')).toBe('true');
		expect(group.nextElementSibling?.classList.contains('h-2')).toBe(true);
		await fireEvent.click(group);
		await waitFor(() => expect(container.querySelectorAll('[data-chat-row-id]')).toHaveLength(0));
		expect(group.getAttribute('aria-expanded')).toBe('false');
	});

	it('keeps moved disclosures but prunes evicted ones when a hidden pane is revealed', async () => {
		localStorage.setItem(LOCAL_STORAGE_KEYS.localSettings, JSON.stringify({ combineToolUseMessages: true }));
		const transcript = new ActiveTranscriptState(undefined, null, { combineMessages: true });
		const original = disclosureRows(10);
		const replace = (rows: Parameters<typeof seedTranscript>[3]) =>
			seedTranscript(transcript, 'chat-1', 'generation-1', rows, {
				lastOrdinal: rows.at(-1)!.ordinal, pageOldestOrdinal: rows[0].ordinal, nextBeforeOrdinal: null, hasMore: false,
			});
		replace(original);
		const { rerender, unmount } = render(ConversationFeedTestHost, { transcript });
		const group = () => screen.findByRole('button', { name: 'Execute 2 commands' });
		const thinking = () => screen.findByRole('button', { name: 'Thinking' });
		try {
			await fireEvent.click(await group());
			await fireEvent.click(await thinking());
			replace([{ ordinal: 9, message: new AssistantMessage(disclosureTimestamp, 'Earlier') }, ...original]);
			await screen.findByText('Earlier');
			expect((await group()).getAttribute('aria-expanded')).toBe('true');
			expect((await thinking()).getAttribute('aria-expanded')).toBe('false');
			await rerender({ isVisible: false });
			replace([{ ordinal: 20, message: new AssistantMessage(disclosureTimestamp, 'Different window') }]);
			await rerender({ isVisible: true });
			await screen.findByText('Different window');
			replace(original);
			await screen.findByText('Synthetic thinking');
			expect((await group()).getAttribute('aria-expanded')).toBe('false');
			expect((await thinking()).getAttribute('aria-expanded')).toBe('true');
		} finally {
			unmount();
			transcript.transcriptCache.flush();
		}
	});

	it('keeps grouping and focus unchanged when combination is disabled in another tab', async () => {
		localStorage.setItem(LOCAL_STORAGE_KEYS.localSettings, JSON.stringify({ combineToolUseMessages: true }));
		const { container } = render(ConversationFeedTestHost, { transcriptScenario: 'tool-run' });
		const group = await screen.findByRole('button', { name: 'Execute 3 commands' });
		group.focus();

		const snapshot = JSON.parse(localStorage.getItem(LOCAL_STORAGE_KEYS.localSettings) ?? '{}');
		const newValue = JSON.stringify({ ...snapshot, combineToolUseMessages: false });
		localStorage.setItem(LOCAL_STORAGE_KEYS.localSettings, newValue);
		window.dispatchEvent(new StorageEvent('storage', {
			key: LOCAL_STORAGE_KEYS.localSettings,
			newValue,
			storageArea: localStorage,
		}));

		await tick();
		expect(container.querySelector('[data-chat-tool-group]')).not.toBeNull();
		expect(document.activeElement).toBe(group);
	});

	it('moves focus from a member to the summary before explicitly collapsing', async () => {
		localStorage.setItem(LOCAL_STORAGE_KEYS.localSettings, JSON.stringify({ combineToolUseMessages: true }));
		const { container } = render(ConversationFeedTestHost, { transcriptScenario: 'tool-run' });
		const group = await screen.findByRole('button', { name: 'Execute 3 commands' });
		await fireEvent.click(group);
		await waitFor(() => expect(container.querySelectorAll('[data-chat-row-id]')).toHaveLength(3));
		const member = container.querySelector<HTMLElement>('[data-chat-row-id]');
		expect(member).not.toBeNull();
		member!.tabIndex = -1;
		member?.focus();

		group.dispatchEvent(new MouseEvent('click', { bubbles: true }));

		await waitFor(() => expect(group.getAttribute('aria-expanded')).toBe('false'));
		expect(container.querySelectorAll('[data-chat-row-id]')).toHaveLength(0);
		expect(document.activeElement).toBe(group);
	});

	it('keeps a large expanded tool run individually virtualized', async () => {
		localStorage.setItem(LOCAL_STORAGE_KEYS.localSettings, JSON.stringify({ combineToolUseMessages: true }));
		const { container } = render(ConversationFeedTestHost, { transcriptScenario: 'large-tool-run' });
		const group = await screen.findByRole('button', { name: 'Execute 200 commands' });
		expect(screen.getByRole('button', { name: 'Load earlier messages' })).toBeTruthy();
		expect(Number(container.querySelector('[data-chat-virtual-sizer]')?.getAttribute('data-chat-virtual-model-count'))).toBe(4);
		await fireEvent.click(group);
		await waitFor(() => {
			const sizer = container.querySelector('[data-chat-virtual-sizer]');
			expect(Number(sizer?.getAttribute('data-chat-virtual-model-count'))).toBe(203);
			expect(Number(sizer?.getAttribute('data-chat-virtual-count'))).toBeLessThan(100);
		});
		expect(screen.queryByRole('button', { name: 'Load earlier messages' })).toBeNull();
	});

	it('restores the summary or the revealed member at its saved offset, according to the target kind', async () => {
		localStorage.setItem(LOCAL_STORAGE_KEYS.localSettings, JSON.stringify({ combineToolUseMessages: true }));
		const ready = Promise.withResolvers<ConversationViewportPort>();
		const { container } = render(ConversationFeedTestHost, {
			transcriptScenario: 'tool-run',
			onViewportPortChange(port) { if (port) ready.resolve(port); },
		});
		const viewport = await ready.promise;
		const group = await screen.findByRole('button', { name: 'Execute 3 commands' });
		const seek = vi.spyOn(VirtualListController.prototype, 'scrollToAnchor');
		const aligned = vi.spyOn(VirtualListController.prototype, 'scrollToIndex');
		const id = 'generation-1:2';
		const keyOf = (element: Element) =>
			element.closest<HTMLElement>('[data-chat-virtual-item]')!.dataset.chatVirtualItem;
		expect(await viewport.scrollToTarget(
			{ kind: 'presentation-row', id }, { viewportOffset: -8.25 },
		)).toBe('completed');
		expect(seek).toHaveBeenCalledExactlyOnceWith(keyOf(group), -8.25);
		expect(seek).toHaveLastReturnedWith({ kind: 'scheduled' });
		expect(group.getAttribute('aria-expanded')).toBe('false');
		expect(container.querySelector(`[data-chat-row-id="${id}"]`)).toBeNull();

		expect(await viewport.scrollToTarget({ kind: 'row', id }, { viewportOffset: 6.5 })).toBe('completed');
		const member = container.querySelector(`[data-chat-row-id="${id}"]`);
		expect(member).not.toBeNull();
		expect(seek).toHaveBeenNthCalledWith(2, keyOf(member!), 6.5);
		expect(seek).toHaveLastReturnedWith({ kind: 'scheduled' });
		expect(aligned).not.toHaveBeenCalled();
		expect(group.getAttribute('aria-expanded')).toBe('true');
		await fireEvent.click(group);
		await waitFor(() => expect(group.getAttribute('aria-expanded')).toBe('false'));
		expect(container.querySelector('[data-chat-row-id]')).toBeNull();
		for (const ordinal of [1, 3]) {
			aligned.mockClear();
			const memberId = `generation-1:${ordinal}`;
			expect(await viewport.scrollToTarget({ kind: 'row', id: memberId })).toBe('completed');
			const row = container.querySelector(`[data-chat-row-id="${memberId}"]`);
			const wrapper = row?.closest<HTMLElement>('[data-chat-virtual-item]');
			expect(wrapper).toBeTruthy();
			expect(group.getAttribute('aria-expanded')).toBe('true');
			expect(aligned).toHaveBeenCalledExactlyOnceWith(Number(wrapper!.dataset.index), { align: 'center' });
			expect(aligned).toHaveLastReturnedWith({ kind: 'scheduled' });
		}
		expect(seek).toHaveBeenCalledTimes(2);
	});

	it('keeps simultaneous message and permission file links bound to their panel executor', async () => {
		const sessionsStore = createChatSessionsStore();
		const contexts = [
			{ chatId: 'chat-local', executorId: 'local', projectPath: '/workspace/local' },
			{ chatId: 'chat-remote', executorId: '22222222-2222-4222-8222-222222222222', projectPath: '/workspace/remote' },
		];
		for (const context of contexts) sessionsStore.createDraft({
			id: context.chatId, projectPath: context.projectPath,
			startup: { executorId: context.executorId, agentId: 'codex', model: 'synthetic', permissionMode: 'default', thinkingMode: 'none', agentSettings: { ownerId: 'codex', schemaVersion: 1, values: {} }, firstMessage: 'Synthetic chat' },
		});
		const open = vi.spyOn(FileSessionRegistry.prototype, 'open').mockResolvedValue(null);
		const feeds = contexts.map((chatContext) => render(ConversationFeedTestHost, {
			chatContext, sessionsStore, transcriptScenario: 'file-links',
		}));
		for (const selected of contexts) {
			sessionsStore.setSelectedChatId(selected.chatId);
			await tick();
			for (const [index, context] of contexts.entries()) {
				const links = await waitFor(() => {
					const elements = feeds[index].container.querySelectorAll<HTMLAnchorElement>('a[href$=".txt"]');
					expect(elements).toHaveLength(2);
					return elements;
				});
				open.mockClear();
				for (const link of links) await fireEvent.click(link);
				if (context.executorId === 'local') {
					expect(open.mock.calls.map(([request]) => request.relativePath)).toEqual(['local/message.txt', 'local/plan.txt']);
				} else {
					expect(open).not.toHaveBeenCalled();
				}
			}
		}
	});

	it('removes Fork from an open menu during provisional presentation and restores it with authority', async () => {
		const modelCatalogStore = createModelCatalogStore();
		vi.spyOn(modelCatalogStore, 'supportsForkAtMessage').mockReturnValue(true);
		vi.spyOn(modelCatalogStore, 'supportsForkWhileRunning').mockReturnValue(true);
		const onForkChat = vi.fn();
		const chatContext = {
			chatId: 'chat-1',
			executorId: 'local',
			projectPath: '/workspace',
			executorBindingAuthoritative: true,
		};
		const { container, rerender } = render(ConversationFeedTestHost, {
			transcriptScenario: 'row-ids', modelCatalogStore, onForkChat, chatContext,
		});
		await screen.findByText('Durable user message');
		const trigger = container.querySelector<HTMLElement>(
			'[data-chat-row-id="generation-1:1"] [data-slot="context-menu-trigger"]',
		)!;
		await fireEvent.contextMenu(trigger);
		await screen.findByRole('menuitem', { name: 'Fork at message' });

		await rerender({ chatContext: { ...chatContext, executorBindingAuthoritative: false } });
		await waitFor(() => expect(screen.queryByRole('menuitem', { name: 'Fork at message' })).toBeNull());
		expect(screen.getByRole('menuitem', { name: 'Copy text' })).toBeTruthy();

		await rerender({ chatContext });
		await fireEvent.click(await screen.findByRole('menuitem', { name: 'Fork at message' }));
		expect(onForkChat).toHaveBeenCalledExactlyOnceWith(1);
	});

	afterEach(() => {
		cleanup();
		vi.restoreAllMocks();
		localStorage.removeItem(LOCAL_STORAGE_KEYS.localSettings);
		if (originalOffsetHeight) {
			Object.defineProperty(HTMLElement.prototype, 'offsetHeight', originalOffsetHeight);
		}
		if (originalClientHeight) {
			Object.defineProperty(HTMLElement.prototype, 'clientHeight', originalClientHeight);
		}
	});

	it('represents viewport insets as measured virtual items', async () => {
		const { container } = render(ConversationFeedTestHost, { transcriptScenario: 'row-ids' });
		const viewport = screen.getByRole('region', { name: 'Chat messages' });

		await waitFor(() =>
			expect(container.querySelector('[data-chat-feed-viewport-start-spacer]')).toBeTruthy(),
		);
		expect(container.querySelector('[data-chat-feed-viewport-end-spacer]')).toBeTruthy();
		expect(viewport.classList.contains('pt-3')).toBe(false);
		expect(viewport.classList.contains('pb-3')).toBe(false);
	});

	it('bottom-aligns non-empty feeds without changing empty-state alignment', async () => {
		const populated = render(ConversationFeedTestHost, { transcriptScenario: 'row-ids' });
		await waitFor(() =>
			expect(populated.container.querySelector('[data-chat-virtual-sizer]')).toBeTruthy(),
		);
		const populatedContent = populated.container.querySelector('[data-chat-feed-content]');
		expect(populatedContent?.classList.contains('min-h-full')).toBe(true);
		expect(populatedContent?.classList.contains('justify-end')).toBe(true);
		populated.unmount();

		const empty = render(ConversationFeedTestHost, { transcriptScenario: 'empty' });
		const emptyContent = empty.container.querySelector('[data-chat-feed-content]');
		expect(emptyContent?.classList.contains('min-h-full')).toBe(false);
		expect(emptyContent?.classList.contains('justify-end')).toBe(false);
	});

	it('uses fixed transcript typography without CSS zoom', async () => {
		const { container } = render(ConversationFeedTestHost, { transcriptScenario: 'row-ids' });

		await waitFor(() => expect(container.querySelector('[data-chat-virtual-sizer]')).toBeTruthy());
		expect(container.querySelector('[data-chat-transcript-scale]')).toBeNull();
		expect(container.querySelector('[style*="zoom"]')).toBeNull();
	});

	it('keeps the viewport busy without showing a loading or empty message during initial load', () => {
		const transcript = new ActiveTranscriptState();
		transcript.beginSnapshotLoad();
		const { container } = render(ConversationFeedTestHost, { transcript });
		const viewport = container.querySelector('[data-chat-scroll-viewport]');
		expect(viewport?.getAttribute('aria-busy')).toBe('true');
		expect(viewport?.textContent?.trim()).toBe('');
	});

	it('delays the initial loading overlay across fetch and positioning without moving the viewport', async () => {
		vi.useFakeTimers();
		try {
			const transcript = new ActiveTranscriptState();
			const epoch = transcript.beginSnapshotLoad();
			const { container, rerender } = render(ConversationFeedTestHost, { transcript });
			const viewport = screen.getByRole('region', { name: 'Chat messages' });
			const overlay = () => container.querySelector('[data-chat-initial-loading-indicator]');
			expect(viewport.getAttribute('aria-busy')).toBe('true');
			await vi.advanceTimersByTimeAsync(149);
			expect(overlay()).toBeNull();
			await vi.advanceTimersByTimeAsync(1);
			const indicator = overlay();
			expect(indicator?.textContent).toContain('Loading messages...');
			expect(indicator?.getAttribute('role')).toBe('status');
			expect(viewport.contains(indicator)).toBe(false);
			await rerender({ isPreparingInitialScroll: true });
			transcript.abortSnapshotLoad(epoch);
			await tick();
			expect(overlay()).toBe(indicator);
			await rerender({ isPreparingInitialScroll: false });
			expect(overlay()).toBeNull();
			expect(viewport.getAttribute('aria-busy')).toBe('false');
		} finally {
			cleanup();
			vi.useRealTimers();
		}
	});

	it('restarts the delay on chat switches and cancels fast or hidden loads', async () => {
		vi.useFakeTimers();
		try {
			const { rerender } = render(ConversationFeedTestHost, { isPreparingInitialScroll: true });
			await vi.advanceTimersByTimeAsync(100);
			await rerender({ chatContext: { chatId: 'chat-2', projectPath: '/workspace' } });
			await vi.advanceTimersByTimeAsync(100);
			expect(screen.queryByText('Loading messages...')).toBeNull();
			await rerender({ isPreparingInitialScroll: false });
			await vi.advanceTimersByTimeAsync(150);
			expect(screen.queryByText('Loading messages...')).toBeNull();
			await rerender({ isPreparingInitialScroll: true, isVisible: false });
			await vi.advanceTimersByTimeAsync(150);
			expect(screen.queryByText('Loading messages...')).toBeNull();
			await rerender({ isVisible: true });
			await vi.advanceTimersByTimeAsync(150);
			expect(screen.getByText('Loading messages...')).toBeTruthy();
		} finally {
			cleanup();
			vi.useRealTimers();
		}
	});

	it('keeps feed content and scrollbar invisible while preparing the initial position', async () => {
		const { container, rerender } = render(ConversationFeedTestHost, {
			transcriptScenario: 'row-ids',
			isPreparingInitialScroll: true,
		});
		const viewport = container.querySelector('[data-chat-scroll-viewport]') as HTMLElement;
		expect(viewport.getAttribute('aria-busy')).toBe('true');
		const content = container.querySelector('[data-chat-feed-content]') as HTMLElement;
		expect(content.className).toContain('invisible');
		for (const scrollbar of container.querySelectorAll('[data-chat-feed-scrollbar]')) {
			expect(scrollbar.className).toContain('invisible');
		}

		await rerender({ isPreparingInitialScroll: false });
		expect(viewport.getAttribute('aria-busy')).toBe('false');
		expect(content.className).not.toContain('invisible');
		for (const scrollbar of container.querySelectorAll('[data-chat-feed-scrollbar]')) {
			expect(scrollbar.className).not.toContain('invisible');
		}
	});

	it('widens the draggable scrollbar for fine pointers', async () => {
		const { container } = render(ConversationFeedTestHost, {
			transcriptScenario: 'twenty-thousand',
		});
		const { scrollbar } = await showFeedScrollbar(container);

		expect(scrollbar.classList.contains('w-1.5')).toBe(true);
		expect(scrollbar.classList.contains('pointer-fine:w-3')).toBe(true);
	});

	it('auto-hides after scrolling while retaining the track and viewport', async () => {
		const onUserScrollIntent = vi.fn();
		const { container } = render(ConversationFeedTestHost, {
			transcriptScenario: 'twenty-thousand',
			onUserScrollIntent,
		});
		const { scrollbar, viewport } = await showFeedScrollbar(container);
		expect(scrollbar.dataset.state).toBe('hidden');
		viewport.scrollTop = 100;
		await fireEvent.scroll(viewport);
		expect(scrollbar.dataset.state).toBe('visible');
		await waitFor(() => expect(scrollbar.dataset.state).toBe('hidden'), { timeout: 1_500 });
		expect(scrollbar.isConnected).toBe(true);
		expect(onUserScrollIntent).not.toHaveBeenCalled();

		const newValue = JSON.stringify({ autoHideChatScrollbar: false });
		localStorage.setItem(LOCAL_STORAGE_KEYS.localSettings, newValue);
		window.dispatchEvent(
			new StorageEvent('storage', {
				key: LOCAL_STORAGE_KEYS.localSettings,
				newValue,
				storageArea: localStorage,
			}),
		);
		await tick();
		expect(container.querySelector('[data-chat-scrollbar-auto-hide="false"]')).not.toBeNull();
		expect(container.querySelector('[data-chat-scroll-viewport]')).toBe(viewport);
		expect(viewport.scrollTop).toBe(100);
		expect(onUserScrollIntent).not.toHaveBeenCalled();
	});

	it('reports an immediate scrollbar track jump from its committed offset', async () => {
		let feedViewport: HTMLElement | null = null;
		const observedScrollTops: number[] = [];
		const onUserScrollIntent = vi.fn(() => observedScrollTops.push(feedViewport?.scrollTop ?? -1));
		const { container } = render(ConversationFeedTestHost, {
			onUserScrollIntent,
			transcriptScenario: 'twenty-thousand',
		});
		const { scrollbar, thumb, viewport } = await showFeedScrollbar(container);
		feedViewport = viewport;
		viewport.scrollTop = 500;
		vi.spyOn(thumb, 'getBoundingClientRect').mockReturnValue({ top: 80, bottom: 120 } as DOMRect);
		document.addEventListener('pointerdown', () => (viewport.scrollTop = 0), { once: true });

		await fireEvent.pointerDown(scrollbar, { button: 0, clientY: 90, pointerId: 1 });

		expect(onUserScrollIntent.mock.calls).toEqual([['earlier']]);
		expect(observedScrollTops).toEqual([500]);
		expect(viewport.scrollTop).toBe(0);
	});

	it('reports wheel direction over the custom scrollbar before it scrolls', async () => {
		let feedViewport: HTMLElement | null = null;
		const observedScrollTops: number[] = [];
		const onUserScrollIntent = vi.fn(() => observedScrollTops.push(feedViewport?.scrollTop ?? -1));
		const { container } = render(ConversationFeedTestHost, {
			onUserScrollIntent,
			transcriptScenario: 'twenty-thousand',
		});
		const { scrollbar, viewport } = await showFeedScrollbar(container);
		feedViewport = viewport;
		viewport.scrollTop = 500;
		document.addEventListener('wheel', () => (viewport.scrollTop = 0), { once: true });

		await fireEvent.wheel(scrollbar, { deltaY: -40 });
		expect(viewport.scrollTop).toBe(0);
		viewport.scrollTop = 500;
		await fireEvent.wheel(scrollbar, { deltaY: 40 });

		expect(onUserScrollIntent.mock.calls).toEqual([['earlier'], ['later']]);
		expect(observedScrollTops).toEqual([500, 500]);
	});

	it('defers thumb pickup until pointer movement establishes direction', async () => {
		const onUserScrollIntent = vi.fn();
		const { container } = render(ConversationFeedTestHost, {
			onUserScrollIntent,
			transcriptScenario: 'twenty-thousand',
		});
		const { thumb, viewport } = await showFeedScrollbar(container);
		viewport.scrollTop = 500;
		thumb.addEventListener('pointerdown', () => (viewport.scrollTop = 499.5), { once: true });

		await fireEvent.pointerDown(thumb, { button: 0, clientY: 100, pointerId: 2 });
		expect(onUserScrollIntent.mock.calls).toEqual([[null]]);
		await fireEvent.pointerMove(thumb, { buttons: 1, clientY: 80, pointerId: 2 });
		await fireEvent.pointerMove(thumb, { buttons: 1, clientY: 120, pointerId: 2 });
		await fireEvent.pointerUp(thumb, { button: 0, clientY: 120, pointerId: 2 });

		expect(onUserScrollIntent.mock.calls).toEqual([[null], ['earlier'], ['later']]);
	});

	it('keeps the automatic earlier-history boundary out of the transcript', () => {
		const { container } = render(ConversationFeedTestHost, {
			transcriptScenario: 'local-truncation',
		});

		expect(screen.queryByRole('button', { name: 'Load earlier messages' })).toBeNull();
		expect(container.querySelector('[data-transcript-page-boundary="earlier"]')).toBeNull();
	});

	it('shows automatic earlier loading outside virtual geometry', () => {
		const { container } = render(ConversationFeedTestHost, {
			transcriptScenario: 'loading-earlier',
		});
		const viewport = screen.getByRole('region', { name: 'Chat messages' });
		const indicator = container.querySelector<HTMLElement>('[data-chat-earlier-loading-indicator]');

		expect(indicator?.textContent).toContain('Loading earlier messages...');
		expect(indicator?.classList.contains('top-2')).toBe(true);
		expect(indicator?.classList.contains('left-1/2')).toBe(true);
		expect(indicator?.classList.contains('-translate-x-1/2')).toBe(true);
		expect(indicator?.classList.contains('size-8')).toBe(true);
		expect(indicator?.classList.contains('rounded-full')).toBe(true);
		expect(indicator?.classList.contains('border')).toBe(true);
		expect(indicator?.classList.contains('bg-background')).toBe(true);
		expect(indicator?.classList.contains('shadow-none')).toBe(true);
		expect(indicator?.classList.contains('inset-x-0')).toBe(false);
		expect(screen.getByText('Loading earlier messages...').classList.contains('sr-only')).toBe(
			true,
		);
		expect(indicator?.closest('[data-chat-virtual-sizer]')).toBeNull();
		expect(viewport.contains(indicator)).toBe(false);
		expect(viewport.getAttribute('aria-busy')).toBe('true');
		expect(screen.queryByRole('button', { name: 'Load earlier messages' })).toBeNull();
		expect(container.querySelector('[data-transcript-page-boundary="earlier"]')).toBeNull();
	});

	it('renders later loading below the transcript without a native bottom anchor', async () => {
		const { container } = render(ConversationFeedTestHost, {
			transcriptScenario: 'loading-later',
		});
		const transcript = container.querySelector('[data-chat-row-id]');
		const boundary = container.querySelector('[data-transcript-page-boundary="later"]');

		expect(await screen.findByText('Loading later messages...')).toBeTruthy();
		expect(screen.getByRole('region', { name: 'Chat messages' }).getAttribute('aria-busy')).toBe(
			'true',
		);
		expect(transcript?.compareDocumentPosition(boundary as Node)).toBe(
			Node.DOCUMENT_POSITION_FOLLOWING,
		);
		expect(container.querySelector('[data-chat-bottom-anchor]')).toBeNull();
	});

	it('keeps an earlier failure in flow as a directional retry', async () => {
		const { container } = render(ConversationFeedTestHost, {
			transcriptScenario: 'error-earlier',
		});
		const retry = await screen.findByRole('button', { name: 'Retry earlier messages' });
		const boundary = container.querySelector('[data-transcript-page-boundary="earlier"]');
		const transcript = container.querySelector('[data-chat-row-id]');
		if (!boundary || !transcript) throw new Error('Expected the earlier boundary and transcript');

		expect(boundary.compareDocumentPosition(transcript)).toBe(Node.DOCUMENT_POSITION_FOLLOWING);
		await fireEvent.click(retry);

		const loading = await screen.findByRole('button', { name: 'Loading earlier messages...' });
		expect(loading.getAttribute('aria-busy')).toBe('true');
		expect(container.querySelector('[data-transcript-page-boundary="earlier"]')).toBe(boundary);
		expect(container.querySelector('[data-chat-earlier-loading-indicator]')).toBeNull();
	});

	it('passes durable and optimistic row identities to mounted virtual rows', async () => {
		const { container } = render(ConversationFeedTestHost, { transcriptScenario: 'row-ids' });

		await waitFor(() =>
			expect(
				Array.from(
					container.querySelectorAll<HTMLElement>('[data-chat-row-id]'),
					(row) => row.dataset.chatRowId,
				),
			).toEqual(['generation-1:1', 'optimistic:message-1']),
		);
	});

	it('uses a non-live browsing region and a stable dedicated announcer', () => {
		const { container } = render(ConversationFeedTestHost, { transcriptScenario: 'row-ids' });
		const viewport = screen.getByRole('region', { name: 'Chat messages' });
		const announcer = container.querySelector('[role="status"]');

		expect(viewport.getAttribute('aria-live')).toBe('off');
		expect(announcer?.getAttribute('aria-live')).toBe('polite');
		expect(announcer?.closest('[data-chat-virtual-sizer]')).toBeNull();
	});

	it('publishes a fresh live-region executor for repeated identical announcements', async () => {
		const { container } = render(ConversationFeedTestHost, {
			transcriptScenario: 'row-ids',
			showAnnouncementTrigger: true,
		});
		const status = container.querySelector<HTMLElement>('[role="status"]');
		const button = screen.getByRole('button', { name: 'Announce' });

		await fireEvent.click(button);
		await waitFor(() => expect(status?.textContent).toBe('Repeated update'));
		const firstNode = status?.firstElementChild;
		const firstSequence = status?.dataset.chatFeedAnnouncementSequence;
		await fireEvent.click(button);
		await waitFor(() =>
			expect(status?.dataset.chatFeedAnnouncementSequence).not.toBe(firstSequence),
		);

		expect(status?.textContent).toBe('Repeated update');
		expect(status?.firstElementChild).not.toBe(firstNode);
	});

	it('suspends hidden feed projection and coverage until committed rows are revealed', async () => {
		const transcript = new ActiveTranscriptState();
		const messages = [1, 2, 3].map(ordinal => ({
			ordinal, message: new AssistantMessage('2026-01-01T00:00:00.000Z', `Synthetic row ${ordinal}`),
		}));
		seedTranscript(transcript, 'chat-1', 'generation-1', messages.slice(0, 1), {
			lastOrdinal: 1, pageOldestOrdinal: 1, nextBeforeOrdinal: null, hasMore: false,
		});
		const project = vi.spyOn(ConversationFeedProjectionState.prototype, 'reconcile');
		const reconcileGroups = vi.spyOn(ConversationToolGroupState.prototype, 'reconcile');
		const closeTransients = vi.spyOn(ConversationFeedRetentionState.prototype, 'closeAllTransients');
		const onCoverageChange = vi.fn();
		const { container, rerender, unmount } = render(ConversationFeedTestHost, { transcript, onCoverageChange });
		try {
			await screen.findByText('Synthetic row 1');
			const originalRow = container.querySelector('[data-chat-row-id="generation-1:1"]');
			closeTransients.mockClear();
			await rerender({ isVisible: false });
			expect(closeTransients).toHaveBeenCalled();
			project.mockClear();
			reconcileGroups.mockClear();
			onCoverageChange.mockClear();
			for (const entry of messages.slice(1)) {
				expect(transcript.applyMessages('chat-1', 'generation-1', [entry], entry.ordinal, entry.ordinal)).toBe('applied');
				await tick();
			}
			expect(transcript.entries).toEqual(messages);
			expect(project).not.toHaveBeenCalled();
			expect(reconcileGroups).not.toHaveBeenCalled();
			expect(onCoverageChange).not.toHaveBeenCalled();
			expect(container.querySelectorAll('[data-chat-row-id]')).toHaveLength(1);
			await rerender({ isVisible: true });
			await waitFor(() => expect(container.querySelectorAll('[data-chat-row-id]')).toHaveLength(3));
			expect(container.querySelector('[data-chat-row-id="generation-1:1"]')).toBe(originalRow);
			expect([...container.querySelectorAll<HTMLElement>('[data-chat-row-id]')].map(row => row.dataset.chatRowId))
				.toEqual(['generation-1:1', 'generation-1:2', 'generation-1:3']);
			expect(onCoverageChange).toHaveBeenCalled();
		} finally {
			unmount();
			transcript.transcriptCache.flush();
			localStorage.clear();
		}
	});

	it('cancels queued announcements on hide and does not announce hidden updates on reveal', async () => {
		vi.useFakeTimers();
		try {
			const { container, rerender } = render(ConversationFeedTestHost, {
				transcriptScenario: 'row-ids', showAnnouncementTrigger: true,
			});
			const status = container.querySelector<HTMLElement>('[role="status"]')!;
			const announce = screen.getByRole('button', { name: 'Announce' });
			await fireEvent.click(announce);
			expect(status.textContent).toBe('');
			await rerender({ isVisible: false });
			await vi.advanceTimersByTimeAsync(CHAT_FEED_ANNOUNCEMENT_BATCH_MS);
			expect(status.textContent).toBe('');
			await fireEvent.click(announce);
			await vi.advanceTimersByTimeAsync(CHAT_FEED_ANNOUNCEMENT_BATCH_MS);
			expect(status.textContent).toBe('');
			await rerender({ isVisible: true });
			await vi.advanceTimersByTimeAsync(CHAT_FEED_ANNOUNCEMENT_BATCH_MS);
			expect(status.textContent).toBe('');
			await fireEvent.click(announce);
			await vi.advanceTimersByTimeAsync(CHAT_FEED_ANNOUNCEMENT_BATCH_MS);
			expect(status.textContent).toBe('Repeated update');
		} finally {
			cleanup();
			vi.useRealTimers();
		}
	});

	it('renders a bounded virtual range instead of every loaded transcript row', () => {
		const { container } = render(ConversationFeedTestHost, {
			transcriptScenario: 'local-truncation',
		});
		const mountedItems = container.querySelectorAll('[data-chat-virtual-item]').length;
		const mountedTranscriptRows = container.querySelectorAll('[data-chat-row-id]').length;
		expect(mountedItems).toBeGreaterThan(0);
		expect(mountedTranscriptRows).toBeGreaterThan(0);
		expect(mountedItems).toBeLessThan(120);
		expect(container.querySelector('[data-chat-virtual-sizer]')).toBeTruthy();
	});

	it('resolves row attachments only for newly rendered keys on a range-only scroll', async () => {
		const item = vi.spyOn(ConversationFeedVirtualController.prototype, 'item');
		const { container } = render(ConversationFeedTestHost, {
			transcriptScenario: 'local-truncation',
		});
		const viewport = container.querySelector<HTMLElement>('[data-chat-scroll-viewport]')!;
		const sizer = container.querySelector<HTMLElement>('[data-chat-virtual-sizer]')!;
		sizer.getBoundingClientRect = () => new DOMRect(0, -viewport.scrollTop, 900, 0);
		const rows = () => [...sizer.querySelectorAll<HTMLElement>('[data-chat-virtual-item]')];
		await tick();
		const before = new Set(rows());
		item.mockClear();

		viewport.scrollTop = 380;
		await fireEvent.scroll(viewport);
		const after = rows();
		const added = after.filter((row) => !before.has(row));
		expect(added.length).toBeGreaterThan(0);
		expect(added.length).toBeLessThan(after.length);
		expect(item.mock.calls.map(([key]) => key).sort()).toEqual(
			added.map((row) => row.dataset.chatVirtualItem).sort(),
		);
	});

	it('bounds a twenty-thousand-entry payload before virtual projection', async () => {
		const { container } = render(ConversationFeedTestHost, {
			transcriptScenario: 'twenty-thousand',
		});
		await waitFor(
			() => {
				const sizer = container.querySelector('[data-chat-virtual-sizer]');
				expect(sizer?.getAttribute('data-chat-transcript-entry-count')).toBe('200');
				expect(sizer?.getAttribute('data-chat-virtual-model-count')).toBe('202');
				const mountedItems = container.querySelectorAll('[data-chat-virtual-item]').length;
				const mountedTranscriptRows = container.querySelectorAll('[data-chat-row-id]').length;
				expect(mountedItems).toBeGreaterThan(0);
				expect(mountedTranscriptRows).toBeGreaterThan(0);
				expect(mountedItems).toBeLessThan(60);
			},
			{ timeout: 10_000 },
		);
	});

	it('ignores a connected stale row measurement after the item count shrinks', async () => {
		let staleRow: HTMLElement | null = null;
		try {
			const { container } = render(ConversationFeedTestHost, {
				transcriptScenario: 'count-shrink',
			});
			await waitFor(() =>
				expect(
					container
						.querySelector('[data-chat-virtual-sizer]')
						?.getAttribute('data-chat-virtual-model-count'),
				).toBe('122'),
			);
			const mountedRows = [
				...container.querySelectorAll<HTMLElement>('[data-chat-virtual-item]'),
			].filter((item) => item.querySelector('[data-chat-row-id]'));
			staleRow = mountedRows.at(-1) ?? null;
			if (!staleRow) throw new Error('Expected a measured virtual row');
			const staleIndex = Number(staleRow.dataset.index);
			expect(staleIndex).toBeGreaterThanOrEqual(22);
			const staleObserver = ResizeObserverHarness.instances.find((observer) =>
				observer.observed.has(staleRow as HTMLElement),
			);
			if (!staleObserver) throw new Error('Expected the stale row to be observed');
			ResizeObserverHarness.emitFrom(staleObserver, staleRow, 900, 240);

			await fireEvent.click(screen.getByRole('button', { name: 'Shrink transcript' }));
			await waitFor(() =>
				expect(
					container
						.querySelector('[data-chat-virtual-sizer]')
						?.getAttribute('data-chat-virtual-model-count'),
				).toBe('22'),
			);
			expect(staleRow.isConnected).toBe(false);
			document.body.append(staleRow);
			expect(staleRow.isConnected).toBe(true);
			ResizeObserverHarness.emitFrom(staleObserver, staleRow, 900, 10_000);

			await new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
			await waitFor(() => {
				const indexes = [
					...container.querySelectorAll<HTMLElement>('[data-chat-virtual-item]'),
				].map((item) => Number(item.dataset.index));
				expect(indexes.length).toBeGreaterThan(0);
				expect(indexes.every((index) => index >= 0 && index < 22)).toBe(true);
				expect(
					Number.parseFloat(
						container.querySelector<HTMLElement>('[data-chat-virtual-sizer]')?.style.height ?? '0',
					),
				).toBeLessThan(10_000);
			});
		} finally {
			staleRow?.remove();
		}
	});

	it('preserves measured survivor geometry across count shrink and a later publication', async () => {
		const { container } = render(ConversationFeedTestHost, {
			transcriptScenario: 'count-shrink-survivors',
		});
		await waitFor(() =>
			expect(
				container
					.querySelector('[data-chat-virtual-sizer]')
					?.getAttribute('data-chat-virtual-model-count'),
			).toBe('122'),
		);
		const measuredRow = container
			.querySelector('[data-chat-row-id="generation-1:120"]')
			?.closest<HTMLElement>('[data-chat-virtual-item]');
		const followingRow = measuredRow?.nextElementSibling as HTMLElement | null;
		if (!measuredRow || !followingRow) {
			throw new Error('Expected the mounted tail row and end spacer');
		}
		const survivorKey = measuredRow.dataset.chatVirtualItem;
		expect(survivorKey).toBeTruthy();
		const viewport = container.querySelector<HTMLElement>('[data-chat-scroll-viewport]');
		if (!viewport) throw new Error('Expected the Chat viewport');
		ResizeObserverHarness.emit(viewport, 900, 720);
		ResizeObserverHarness.emit(measuredRow, 900, 600);
		viewport.scrollTop += 37;
		await fireEvent.scroll(viewport);

		await fireEvent.click(screen.getByRole('button', { name: 'Shrink transcript keeping tail' }));
		await tick();
		await fireEvent.click(screen.getByRole('button', { name: 'Show earlier error' }));
		await tick();
		await waitFor(() =>
			expect(
				container
					.querySelector('[data-chat-virtual-sizer]')
					?.getAttribute('data-chat-virtual-model-count'),
			).toBe('23'),
		);
		expect(measuredRow.isConnected).toBe(true);
		expect(followingRow.isConnected).toBe(true);
		expect(measuredRow.dataset.chatVirtualItem).toBe(survivorKey);
		await waitFor(() => {
			const start = (element: HTMLElement): number =>
				Number(element.style.transform.match(/translateY\(([-\d.]+)px\)/)?.[1] ?? Number.NaN);
			expect(start(followingRow) - start(measuredRow)).toBe(600);
		});
	});

	it('updates Bash filtering from remote settings snapshots', async () => {
		const remoteSettingsStore = new RemoteSettingsStore();
		const { container } = render(ConversationFeedTestHost, {
			transcriptScenario: 'bash-filter',
			remoteSettingsStore,
		});

		await waitFor(() => {
			expect(container.querySelectorAll('[data-chat-row-id]')).toHaveLength(1);
		});

		remoteSettingsStore.applySnapshot(
			makeRemoteSettingsSnapshot({
				version: 1,
				ui: { hiddenBashCommandPatterns: [{ pattern: 'git *', mode: 'glob' }] },
			}),
		);
		await waitFor(() => {
			expect(container.querySelectorAll('[data-chat-row-id]')).toHaveLength(0);
		});

		remoteSettingsStore.applySnapshot(
			makeRemoteSettingsSnapshot({
				version: 2,
				ui: { hiddenBashCommandPatterns: [] },
			}),
		);
		await waitFor(() => {
			expect(container.querySelectorAll('[data-chat-row-id]')).toHaveLength(1);
		});
	});

	it('renders assistant-progress with Markdown and hint when Show thinking is off and keeps both identical rows', async () => {
		const transcript = new ActiveTranscriptState();
		const ts = '2026-01-01T00:00:00.000Z';
		seedTranscript(transcript, 'chat-1', 'generation-1', [
			{ ordinal: 1, message: new UserMessage(ts, 'User prompt') },
			{ ordinal: 2, message: new ThinkingMessage(ts, 'Hidden thinking text') },
			{ ordinal: 3, message: new AssistantProgressMessage(ts, '**Progress** words here') },
			{ ordinal: 4, message: new AssistantMessage(ts, '**Progress** words here') },
		], { lastOrdinal: 4, pageOldestOrdinal: 1, nextBeforeOrdinal: null, hasMore: false });
		transcript.revealAllLoadedMessages();
		const settings = createLocalSettingsStore();
		settings.showThinking = false;
		settings.combineToolUseMessages = false;

		const { container } = render(ConversationFeedTestHost, { transcript, localSettings: settings });
		try {
			await waitFor(() => {
				expect(container.querySelectorAll('[data-chat-message-type="assistant-progress"]')).toHaveLength(1);
				expect(container.querySelectorAll('[data-chat-message-type="assistant-message"]')).toHaveLength(1);
			});
			const progressRow = container.querySelector<HTMLElement>('[data-chat-message-type="assistant-progress"]');
			const assistantRow = container.querySelector<HTMLElement>('[data-chat-message-type="assistant-message"]');
			expect(progressRow).not.toBeNull();
			expect(assistantRow).not.toBeNull();
			await waitFor(() => {
				expect(progressRow?.querySelector('strong')?.textContent).toBe('Progress');
				expect(assistantRow?.querySelector('strong')?.textContent).toBe('Progress');
			});
			expect(progressRow?.querySelector('[data-slot="chat-event-card"]')).toBeNull();
			expect(progressRow?.querySelector('article')).toBeNull();
			const hint = progressRow?.querySelector<HTMLElement>('[data-slot="assistant-progress-hint"]');
			expect(hint?.tagName).toBe('P');
			expect(hint?.textContent?.trim()).toBe('Summarized by the provider, wording may differ');
			expect(hint?.querySelector('svg')).toBeNull();
			expect(hint?.querySelector('button')).toBeNull();
			expect(hint?.hasAttribute('title')).toBe(false);
			expect(hint?.querySelector('.sr-only')).toBeNull();
			expect(hint?.className).not.toMatch(/\bborder\b|\bbg-|\bshadow\b|\brounded\b/);
			expect(progressRow?.querySelector('.typography-chat-prose')?.className).toBe(assistantRow?.querySelector('.typography-chat-prose')?.className);
			expect(progressRow?.querySelector('.markdown-body')?.className).toBe(assistantRow?.querySelector('.markdown-body')?.className);
			expect(container.querySelector('[data-chat-message-type="thinking"]')).toBeNull();

			expect(screen.getByText('Summarized by the provider, wording may differ')).toBeTruthy();
			expect(screen.getAllByText('Summarized by the provider, wording may differ')).toHaveLength(1);
			expect(container.querySelectorAll('[data-slot="assistant-progress-hint"]')).toHaveLength(1);

			settings.showThinking = true;
			await tick();
			await waitFor(() => expect(container.querySelector('[data-chat-message-type="thinking"]')).not.toBeNull());
			expect(container.querySelectorAll('[data-chat-message-type="assistant-progress"]')).toHaveLength(1);

			settings.showThinking = false;
			await tick();
			await waitFor(() => expect(container.querySelector('[data-chat-message-type="thinking"]')).toBeNull());
			const assistantRows = container.querySelectorAll('[data-chat-message-type="assistant-message"]');
			expect(assistantRows).toHaveLength(1);
			expect(assistantRows[0]?.querySelector('strong')?.textContent).toBe('Progress');
			expect(container.querySelectorAll('[data-chat-message-type="assistant-progress"]')).toHaveLength(1);
		} finally {
			transcript.transcriptCache.flush();
		}
	});

	it('announces a live assistant-progress update once and still announces following identical assistant text', async () => {
		vi.useFakeTimers();
		const transcript = new ActiveTranscriptState();
		const ts = '2026-01-01T00:00:00.000Z';
		const settings = createLocalSettingsStore();
		settings.showThinking = false;
		settings.combineToolUseMessages = false;
		try {
			seedTranscript(transcript, 'chat-1', 'generation-1', [
				{ ordinal: 1, message: new UserMessage(ts, 'Initial prompt') },
			], { lastOrdinal: 1, pageOldestOrdinal: 1, nextBeforeOrdinal: null, hasMore: false });
			transcript.revealAllLoadedMessages();
			const { container } = render(ConversationFeedTestHost, { transcript, localSettings: settings });
			await tick();
			await vi.advanceTimersByTimeAsync(CHAT_FEED_ANNOUNCEMENT_BATCH_MS);
			await tick();

			const status = container.querySelector<HTMLElement>('[data-chat-feed-announcement-sequence]');
			if (!status) throw new Error('Expected the feed announcement live region');
			const baseSequence = Number(status.dataset.chatFeedAnnouncementSequence);
			expect(status.textContent).toBe('');

			expect(transcript.applyMessages('chat-1', 'generation-1', [
				{ ordinal: 2, message: new AssistantProgressMessage(ts, '**Progress** update text') },
			], 2, 2)).toBe('applied');
			await tick();
			await tick();
			await vi.advanceTimersByTimeAsync(CHAT_FEED_ANNOUNCEMENT_BATCH_MS);
			await tick();

			expect(status.textContent?.split('\n')).toEqual(['Summarized', 'Progress update text']);
			expect(Number(status.dataset.chatFeedAnnouncementSequence)).toBe(baseSequence + 1);
			const firstAnnouncedNode = status.firstElementChild;

			await vi.advanceTimersByTimeAsync(CHAT_FEED_ANNOUNCEMENT_BATCH_MS * 4);
			await tick();
			expect(Number(status.dataset.chatFeedAnnouncementSequence)).toBe(baseSequence + 1);
			expect(status.textContent).toBe('Summarized\nProgress update text');

			expect(transcript.applyMessages('chat-1', 'generation-1', [
				{ ordinal: 3, message: new AssistantMessage(ts, '**Progress** update text') },
			], 3, 3)).toBe('applied');
			await tick();
			await tick();
			await vi.advanceTimersByTimeAsync(CHAT_FEED_ANNOUNCEMENT_BATCH_MS);
			await tick();

			expect(status.textContent).toBe('Progress update text');
			expect(status.textContent).not.toContain('Summarized');
			expect(Number(status.dataset.chatFeedAnnouncementSequence)).toBe(baseSequence + 2);
			expect(status.firstElementChild).not.toBe(firstAnnouncedNode);
			expect(container.querySelectorAll('[data-chat-message-type="assistant-progress"]')).toHaveLength(1);
			expect(container.querySelectorAll('[data-chat-message-type="assistant-message"]')).toHaveLength(1);
		} finally {
			cleanup();
			vi.useRealTimers();
			transcript.transcriptCache.flush();
		}
	});

});
