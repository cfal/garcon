import { afterEach, describe, expect, it, vi } from 'vitest';
import { FakePrimaryConnection } from '$lib/ws/__tests__/fake-primary-connection.js';
import { BrowserViewerController } from '../../viewer/browser-viewer-controller.svelte.js';
import { BrowserTabRegistry } from '../browser-tab-registry.svelte.js';
import {
	FakeBrowserExecutors,
	REMOTE_ID,
	browserList,
	browserLocal,
	browserRemote,
	browserTab,
	fakeBrowserApi,
} from './browser-test-fixtures.svelte.js';

const registries: BrowserTabRegistry[] = [];

function setup(options: { lists?: Parameters<typeof fakeBrowserApi>[0] } = {}) {
	const connection = new FakePrimaryConnection();
	connection.setConnected(true);
	const executors = new FakeBrowserExecutors([browserLocal, browserRemote]);
	const api = fakeBrowserApi(options.lists);
	const registry = new BrowserTabRegistry({ connection, executors, api });
	registries.push(registry);
	return { connection, executors, api, registry };
}

function deferred<T>() {
	let resolve!: (value: T) => void;
	const promise = new Promise<T>((settle) => (resolve = settle));
	return { promise, resolve };
}

const localRef = { executorId: 'local', runtimeId: 'runtime-1', tabId: 'tab-1' };

const still = {
	...localRef,
	type: 'browser-frame',
	seq: 7,
	jpeg: new Uint8Array([1]),
	width: 10,
	height: 10,
	viewportWidth: 10,
	viewportHeight: 10,
} as const;

afterEach(() => {
	for (const registry of registries.splice(0)) registry.destroy();
});

describe('BrowserTabRegistry', () => {
	it('does not present a live viewport or an overridden reconnect snapshot as recovery inventory', async () => {
		const { registry, connection, api } = setup({lists:{local:browserList({tabs:[browserTab()]})}});
		await registry.list('local');
		const refreshed = vi.fn();
		const detach = registry.attachViewer(localRef, vi.fn(), undefined, refreshed);
		const pending = deferred<ReturnType<typeof browserList>>();
		api.list.mockImplementationOnce(() => pending.promise);
		connection.setConnected(false);
		connection.setConnected(true);
		connection.receive({type:'browser-tab-updated', executorId:'local', runtimeId:localRef.runtimeId, tab:browserTab()});
		pending.resolve(browserList({tabs:[browserTab()]}));
		await registry.list('local');
		expect(refreshed).not.toHaveBeenCalled();
		connection.setConnected(false);
		connection.setConnected(true);
		await registry.list('local');
		expect(refreshed).toHaveBeenCalledOnce();
		detach();
	});

	it('replaces a delayed inventory on reconnect', async () => {
		const { registry, connection, api } = setup();
		const pending = deferred<ReturnType<typeof browserList>>();
		api.list
			.mockImplementationOnce(() => pending.promise)
			.mockResolvedValueOnce(browserList({ tabs: [] }));
		const old = registry.list('local');
		connection.setConnected(false);
		connection.setConnected(true);
		pending.resolve(browserList({ tabs: [browserTab()] }));
		await old;
		expect(api.list).toHaveBeenCalledTimes(2);
		expect(registry.tab(localRef)).toBeNull();
	});

	it('prunes closed versions after churn without reviving stale replies', async () => {
		const { registry, connection, api } = setup();
		await registry.list('local');
		const pending = deferred<ReturnType<typeof browserList>>();
		api.list.mockImplementationOnce(() => pending.promise);
		const listing = registry.list('local');
		const writes = vi.spyOn(Map.prototype, 'set');
		let versions: unknown;
		try {
			for (let index = 0; index < 128; index++) {
				const tabId = `churn-${index}`;
				connection.receive({
					type: 'browser-tab-updated',
					executorId: 'local',
					runtimeId: localRef.runtimeId,
					tab: browserTab({ tabId }),
				});
				connection.receive({ type: 'browser-tab-closed', ...localRef, tabId, reason: 'closed' });
			}
			versions =
				writes.mock.contexts[
					writes.mock.calls.findIndex(
						([key, value]) => key === 'local/runtime-1/churn-0' && typeof value === 'number',
					)
				];
		} finally {
			writes.mockRestore();
		}
		pending.resolve(browserList({ tabs: [browserTab({ tabId: 'churn-0' })] }));
		await listing;
		expect(registry.tab({ ...localRef, tabId: 'churn-0' })).toBeNull();
		expect(versions).toEqual(new Map());
	});

	it('keeps a tab closed across a relist and an older navigate reply', async () => {
		const { registry, connection, api } = setup();
		api.list.mockResolvedValueOnce(browserList({ tabs: [browserTab()] }));
		await registry.list('local');
		const pending = deferred<{ runtimeId: string; tab: ReturnType<typeof browserTab> }>();
		api.navigate.mockImplementationOnce(() => pending.promise);
		const navigation = registry.navigate(localRef, { kind: 'reload' });
		connection.receive({ type: 'browser-tab-closed', ...localRef, reason: 'closed' });
		api.list.mockResolvedValueOnce(browserList({ tabs: [] }));
		await registry.list('local');
		pending.resolve({ runtimeId: localRef.runtimeId, tab: browserTab() });
		await navigation;
		expect(registry.tab(localRef)).toBeNull();
	});

	it('discards open replies after closure or executor removal', async () => {
		for (const remove of [false, true]) {
			const { connection, registry, executors } = setup();
			await registry.list('local');
			const opening = registry.open('local');
			if (remove) executors.set([browserRemote]);
			else connection.receive({ type: 'browser-tab-closed', ...localRef, reason: 'closed' });
			await opening;
			expect(registry.tab(localRef)).toBeNull();
		}
	});

	it('does not retire a newer runtime for a late list', async () => {
		const { connection, registry, api } = setup();
		await registry.list('local');
		const pending = deferred<ReturnType<typeof browserList>>();
		api.list.mockImplementationOnce(() => pending.promise);
		const listing = registry.list('local');
		connection.receive({
			type: 'browser-tab-updated',
			executorId: 'local',
			runtimeId: 'new',
			tab: browserTab(),
		});
		pending.resolve(browserList());
		await listing;
		expect(registry.tab({ ...localRef, runtimeId: 'new' })).not.toBeNull();
	});

	it('derives creation hosts from the browser capability with Local first', () => {
		const { executors, registry } = setup();
		executors.set([
			browserRemote,
			{ ...browserLocal, executorServices: { ...browserLocal.executorServices, browser: false } },
		]);
		expect(registry.hosts.map((host) => host.id)).toEqual([REMOTE_ID]);
		expect(registry.hasRemoteHosts).toBe(true);
		executors.set([browserRemote, browserLocal]);
		expect(registry.hosts.map((host) => host.id)).toEqual(['local', REMOTE_ID]);
		expect(registry.canCreate('local')).toBe(true);
	});

	it('lists every ready host on initialize and applies live tab events', async () => {
		const { connection, registry, api } = setup({
			lists: { local: browserList({ tabs: [browserTab()] }) },
		});
		await registry.initialize();
		expect(api.list).toHaveBeenCalledWith('local');
		expect(api.list).toHaveBeenCalledWith(REMOTE_ID);
		expect(registry.tab(localRef)?.title).toBe('Example');

		connection.receive({
			type: 'browser-tab-updated',
			executorId: 'local',
			runtimeId: 'runtime-1',
			tab: browserTab({ tabId: 'tab-2', openedBy: 'agent', holder: 'agent', createdAtMs: 2_000 }),
		});
		expect(registry.orderedTabs.map((entry) => entry.ref.tabId)).toEqual(['tab-1', 'tab-2']);

		connection.receive({
			type: 'browser-tab-closed',
			executorId: 'local',
			runtimeId: 'runtime-1',
			tabId: 'tab-1',
			reason: 'crashed',
		});
		expect(registry.tab(localRef)).toBeNull();
		expect(registry.closure(localRef)).toBe('crashed');
		registry.release(localRef);
		expect(registry.closure(localRef)).toBeNull();
	});

	it('keeps tab events that arrive while a list is in flight', async () => {
		const { connection, registry, api } = setup();
		const pending = deferred<ReturnType<typeof browserList>>();
		api.list.mockImplementationOnce(() => pending.promise);
		const listing = registry.list('local');
		connection.receive({
			type: 'browser-tab-updated',
			executorId: 'local',
			runtimeId: 'runtime-1',
			tab: browserTab({ tabId: 'tab-new' }),
		});
		connection.receive({
			type: 'browser-tab-closed',
			executorId: 'local',
			runtimeId: 'runtime-1',
			tabId: 'tab-1',
			reason: 'closed',
		});
		pending.resolve(browserList({ tabs: [browserTab()] }));
		await listing;
		expect(registry.orderedTabs.map((entry) => entry.ref.tabId)).toEqual(['tab-new']);
	});

	it('retires every tab of a replaced runtime and stops watching them', async () => {
		const { connection, registry } = setup({
			lists: { local: browserList({ tabs: [browserTab()] }) },
		});
		await registry.list('local');
		const detach = registry.attachViewer(localRef, () => undefined);
		expect(connection.sent).toContainEqual(
			expect.objectContaining({ type: 'browser-watch', tabId: 'tab-1' }),
		);

		connection.receive({
			type: 'browser-tab-updated',
			executorId: 'local',
			runtimeId: 'runtime-2',
			tab: browserTab({ tabId: 'tab-9' }),
		});
		expect(registry.tab(localRef)).toBeNull();
		expect(registry.closure(localRef)).toBe('browser-exited');
		expect(registry.inventory('local')?.runtimeId).toBe('runtime-2');
		expect(connection.sent.at(-1)).toEqual({
			type: 'browser-unwatch',
			watchId: expect.any(String),
			executorId: 'local',
			tabId: 'tab-1',
		});
		detach();
	});

	it('relists an executor whose browser subscribed again', async () => {
		const { connection, registry, api } = setup();
		await registry.list(REMOTE_ID);
		api.list.mockClear();
		connection.receive({ type: 'browser-runtime-changed', executorId: REMOTE_ID });
		await vi.waitFor(() => expect(api.list).toHaveBeenCalledWith(REMOTE_ID));
	});

	it.each(['idle', 'busy', 'detach'] as const)(
		'coalesces late viewers into one static replay with peer %s',
		(mode) => {
			vi.stubGlobal('WebSocket', { OPEN: 1 });
			try {
				const { connection, registry } = setup();
				const watches = () => connection.sent.filter((message) => message.type === 'browser-watch');
				const peer = vi.fn();
				const detach = registry.attachViewer(localRef, peer);
				registry.attachViewer(localRef, (frame) => frame.consume());
				expect(watches()).toHaveLength(1);
				const socket = connection.attachBrowserPreview();
				const original = watches()[0].watchId;
				socket.receive({ ...still, watchId: original });
				const first = peer.mock.calls[0][0];
				if (mode === 'idle') first.consume();
				const late = vi.fn();
				registry.attachViewer(localRef, late);
				registry.attachViewer(localRef, late);
				if (mode !== 'idle') {
					expect(watches()).toHaveLength(1);
					expect(first.isCurrent()).toBe(true);
					if (mode === 'detach') detach();
					first.consume();
				}
				registry.attachViewer(localRef, late);
				expect(socket.sent).toHaveLength(1);
				expect(watches()).toHaveLength(2);
				const watchId = watches()[1].watchId;
				expect(watchId).not.toBe(original);
				socket.receive({ ...still, watchId });
				expect(late).toHaveBeenCalledTimes(3);
				peer.mock.calls[1]?.[0].consume();
				for (const [frame] of late.mock.calls) frame.consume();
				expect(socket.sent).toHaveLength(2);
				expect(socket.sent[1]).toMatchObject({ watchId, seq: still.seq });
				expect(watches()).toHaveLength(2);
			} finally {
				vi.unstubAllGlobals();
			}
		},
	);

	it('defers replay through reentrant detach and skips the removed sink', () => {
		vi.stubGlobal('WebSocket', { OPEN: 1 });
		try {
			const { connection, registry } = setup();
			const watches = () => connection.sent.filter((message) => message.type === 'browser-watch');
			const late = vi.fn();
			const skipped = vi.fn();
			const detach = registry.attachViewer(localRef, (frame) => {
				frame.consume();
				registry.attachViewer(localRef, late);
				detachPeer();
				detach();
				frame.consume();
			});
			const detachPeer = registry.attachViewer(localRef, skipped);
			const socket = connection.attachBrowserPreview();
			socket.receive({ ...still, watchId: watches()[0].watchId });
			expect(skipped).not.toHaveBeenCalled();
			expect(late).not.toHaveBeenCalled();
			expect(socket.sent).toHaveLength(1);
			expect(watches()).toHaveLength(2);
			expect(connection.sent.some((message) => message.type === 'browser-unwatch')).toBe(false);
			socket.receive({ ...still, watchId: watches()[1].watchId });
			expect(late).toHaveBeenCalledOnce();
			late.mock.calls[0][0].consume();
			expect(socket.sent).toHaveLength(2);
		} finally {
			vi.unstubAllGlobals();
		}
	});

	it.each([false, true])('replays a static frame after shared decoder recovery with peer busy=%s', async (busy) => {
		vi.useFakeTimers();
		vi.stubGlobal('WebSocket', { OPEN: 1 });
		const { connection, registry } = setup();
		const peer = vi.fn();
		const detachPeer = registry.attachViewer(localRef, peer);
		const bitmap = { width: 10, height: 10, close: vi.fn() };
		const retry = deferred<typeof bitmap>();
		const decodeFrame = vi.fn()
			.mockImplementationOnce(() => new Promise(() => {}))
			.mockReturnValueOnce(retry.promise)
			.mockResolvedValue(bitmap);
		const viewer = new BrowserViewerController({
			port: registry,
			ref: localRef,
			decodeFrame,
			inputEnabled: false,
			resizeAllowed: false,
			tabViewport: null,
		});
		const draw = vi.fn();
		viewer.attachRenderer({ draw });
		try {
			viewer.watch();
			const watches = () => connection.sent.filter((message) => message.type === 'browser-watch');
			expect(watches()).toHaveLength(1);
			const socket = connection.attachBrowserPreview();
			const original = watches()[0].watchId;
			socket.receive({ ...still, watchId: original });
			if (!busy) peer.mock.calls[0][0].consume();
			await vi.advanceTimersByTimeAsync(10000);
			expect(viewer.decodePaused).toBe(true);
			retry.resolve(bitmap);
			await vi.advanceTimersByTimeAsync(0);
			viewer.watch();
			if (busy) {
				expect(watches()).toHaveLength(1);
				expect(peer.mock.calls[0][0].isCurrent()).toBe(true);
				peer.mock.calls[0][0].consume();
			}
			expect(socket.sent).toHaveLength(1);
			expect(watches()).toHaveLength(2);
			const replacement = watches()[1].watchId;
			expect(replacement).not.toBe(original);
			expect(connection.children).toHaveLength(1);
			expect(connection.sent.some((message) => message.type === 'browser-unwatch')).toBe(false);
			socket.receive({ ...still, watchId: original });
			socket.receive({ ...still, watchId: replacement });
			await vi.advanceTimersByTimeAsync(0);
			expect(draw).toHaveBeenCalledOnce();
			expect(peer).toHaveBeenCalledTimes(2);
			peer.mock.calls[1][0].consume();
			expect(socket.sent).toHaveLength(2);
			expect(socket.sent[1]).toMatchObject({ watchId: replacement, seq: 7 });
		} finally {
			viewer.destroy();
			detachPeer();
			vi.unstubAllGlobals();
			vi.useRealTimers();
		}
	});

	it('routes frames to attached viewers and watches each tab once', async () => {
		const { connection, registry } = setup({
			lists: { local: browserList({ tabs: [browserTab()] }) },
		});
		await registry.list('local');
		const first = vi.fn();
		const second = vi.fn();
		const detachBroken = registry.attachViewer(localRef, () => {
			throw new Error('Failed sink');
		});
		const detachFirst = registry.attachViewer(localRef, first);
		const detachSecond = registry.attachViewer(localRef, second);
		expect(connection.sent.filter((message) => message.type === 'browser-watch')).toHaveLength(1);
		vi.stubGlobal('WebSocket', { OPEN: 1 });
		const socket = connection.attachBrowserPreview();
		socket.receive({
			type: 'browser-frame',
			watchId: connection.sent.find((message) => message.type === 'browser-watch')!.watchId,
			executorId: 'local',
			runtimeId: 'runtime-1',
			tabId: 'tab-1',
			seq: 7,
			jpeg: new Uint8Array([1]),
			width: 10,
			height: 10,
			viewportWidth: 10,
			viewportHeight: 10,
		});
		expect(first).toHaveBeenCalledOnce();
		expect(second).toHaveBeenCalledOnce();
		first.mock.calls[0][0].consume();
		expect(socket.sent).toHaveLength(0);
		detachSecond();
		expect(socket.sent).toHaveLength(1);
		second.mock.calls[0][0].consume();
		expect(socket.sent).toHaveLength(1);
		vi.unstubAllGlobals();
		detachFirst();
		expect(connection.sent.some((message) => message.type === 'browser-unwatch')).toBe(false);
		detachBroken();
		expect(connection.sent.at(-1)).toEqual({
			type: 'browser-unwatch',
			watchId: expect.any(String),
			executorId: 'local',
			tabId: 'tab-1',
		});
	});

	it.each(['BROWSER_TAB_NOT_FOUND', 'BROWSER_RUNTIME_CHANGED'])(
		'reports and relists only matching terminal resize errors: %s',
		async (code) => {
			const { connection, registry, api } = setup({
				lists: { local: browserList({ tabs: [browserTab()] }) },
			});
			await registry.list('local');
			api.list.mockClear();
			const detach = registry.attachViewer(
				localRef,
				vi.fn(),
				(result) => result?.resizeId === 'latest',
			);
			const result = {
				...localRef,
				type: 'browser-resize-result',
				resizeId: 'latest',
				ok: false,
				code,
				message: 'Resize failed',
				retryable: false,
			};
			connection.receive({ ...result, resizeId: 'stale' });
			connection.receive({ ...result, runtimeId: 'stale' });
			connection.receive({ ...result, retryable: true });
			expect(api.list).not.toHaveBeenCalled();
			expect(registry.tabError(localRef)).toBeNull();
			const stale = deferred<ReturnType<typeof browserList>>();
			api.list.mockImplementationOnce(() => stale.promise).mockResolvedValueOnce(browserList({ tabs: [] }));
			const previous = registry.list('local');
			connection.receive(result);
			expect(registry.tabError(localRef)).toEqual({ code, message: 'Resize failed' });
			expect(api.list).toHaveBeenCalledTimes(2);
			await registry.list('local');
			expect(registry.tab(localRef)).toBeNull();
			stale.resolve(browserList({ tabs: [browserTab()] }));
			await previous;
			expect(registry.tab(localRef)).toBeNull();
			detach();
		},
	);

	it('records stream errors on the tab and prunes executors that lose the browser service', async () => {
		const { api, connection, executors, registry } = setup({
			lists: { [REMOTE_ID]: browserList({ runtimeId: 'remote-runtime', tabs: [browserTab()] }) },
		});
		await registry.list(REMOTE_ID);
		const remoteRef = { executorId: REMOTE_ID, runtimeId: 'remote-runtime', tabId: 'tab-1' };
		connection.receive({
			type: 'browser-error',
			executorId: REMOTE_ID,
			tabId: 'tab-1',
			code: 'BROWSER_AGENT_IN_CONTROL',
			message: 'An agent is using this tab.',
		});
		expect(registry.tabError(remoteRef)?.code).toBe('BROWSER_AGENT_IN_CONTROL');
		executors.set([browserLocal]);
		expect(registry.tab(remoteRef)).toBeNull();
		expect(registry.inventory(REMOTE_ID)).toBeNull();
		expect(registry.tabError(remoteRef)).toBeNull();
		api.list.mockClear();
		await registry.list(REMOTE_ID);
		expect(api.list).not.toHaveBeenCalled();
		expect(registry.inventory(REMOTE_ID)).toBeNull();
	});

	it('applies mutation responses and fences them by the executor that served them', async () => {
		const { registry, api } = setup();
		await registry.list('local');
		const ref = await registry.open('local');
		expect(ref).toEqual(localRef);
		expect(api.open).toHaveBeenCalledWith({ executorId: 'local', url: null, viewport: null });
		await registry.control(ref, 'release');
		expect(api.control).toHaveBeenCalledWith({ ...ref, action: 'release' });
		expect(registry.tab(ref)?.holder).toBe('none');
		await registry.close(ref);
		expect(registry.tab(ref)).toBeNull();
		expect(registry.closure(ref)).toBe('closed');
		await expect(registry.open('missing-executor')).rejects.toThrow();
	});
});
