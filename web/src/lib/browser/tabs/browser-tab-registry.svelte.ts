import { ApiError } from '$lib/api/client.js';
import { browserTabsApi, type BrowserTabsApi } from '$lib/api/browser.js';
import {
	canCreateOnServiceHost,
	executorServiceHosts,
	hasRemoteServiceHosts,
	type ExecutorHostChoices,
	type ExecutorServiceHost,
} from '$lib/executors/executor-service-hosts.js';
import type { ExecutorsStore } from '$lib/executors/executors-store.svelte.js';
import {
	BrowserTransport,
	type BrowserTabEventMessage,
	type BrowserTransportOptions,
	type ViewerFrame,
	type ResizeResult,
} from '$lib/ws/browser-transport.svelte.js';
import type { PairedConnectionPort } from '$lib/ws/connection.svelte.js';
import {
	BROWSER_MAX_TABS,
	type BrowserCloseReason,
	type BrowserControlAction,
	type BrowserInputEvent,
	type BrowserList,
	type BrowserNavigation,
	type BrowserTab,
	type BrowserTabResponse,
	type BrowserViewport,
} from '$shared/browser';
import * as m from '$lib/paraglide/messages.js';
import { browserTabKey, type BrowserTabRef } from './browser-tab-reference.js';

const MAX_CLOSURE_RECORDS = 32;

export interface BrowserTabEntry {
	readonly ref: BrowserTabRef;
	readonly tab: BrowserTab;
}

export interface BrowserExecutorInventory {
	readonly status: 'loading' | 'ready' | 'failed';
	readonly runtimeId: string | null;
	readonly available: boolean;
	readonly unavailableReason: string | null;
	readonly maxTabs: number;
	readonly error: string | null;
}

export interface BrowserTabError {
	readonly code: string;
	readonly message: string;
}

export type BrowserFrameSink = (frame: ViewerFrame) => void;
type ResizeListener = (result: ResizeResult | null) => boolean;
interface Viewer {
	sink: BrowserFrameSink;
	release?: () => void;
	replay?: BrowserTabRef;
	resized?: ResizeListener;
	refreshed?: (viewport: BrowserViewport) => void;
}

class TabViewers extends Set<Viewer> {
	delivery: 'idle' | 'waiting' | Set<Viewer> = 'idle';
}

export interface BrowserViewerPort {
	readonly streamConnected: boolean;
	attachViewer(
		ref: BrowserTabRef,
		sink: BrowserFrameSink,
		resized?: ResizeListener,
		refreshed?: Viewer['refreshed'],
	): () => void;
	sendInput(ref: BrowserTabRef, event: BrowserInputEvent): boolean;
	resize(ref: BrowserTabRef, viewport: BrowserViewport, resizeId: string): boolean;
}

export type BrowserTransportPort = Pick<
	BrowserTransport,
	'connected' | 'previewStatus' | 'watch' | 'unwatch' | 'forgetWatches' | 'sendInput' | 'resize' | 'destroy'
>;

export interface BrowserTabRegistryDeps {
	connection: PairedConnectionPort;
	executors: Pick<ExecutorsStore, 'executors' | 'label' | 'onChanged'>;
	api?: BrowserTabsApi;
	createTransport?(options: BrowserTransportOptions): BrowserTransportPort;
}

function errorMessage(error: unknown): string {
	return error instanceof Error ? error.message : String(error);
}

export class BrowserTabRegistry implements ExecutorHostChoices, BrowserViewerPort {
	#inventories = $state<Record<string, BrowserExecutorInventory>>({});
	#tabs = $state<Record<string, BrowserTabEntry>>({});
	#closures = $state<Record<string, BrowserCloseReason>>({});
	#errors = $state<Record<string, BrowserTabError>>({});

	readonly #deps: BrowserTabRegistryDeps;
	readonly #api: BrowserTabsApi;
	readonly #transport: BrowserTransportPort;
	readonly #sinks = new Map<string, TabViewers>();
	readonly #listRequests = new Map<string, Promise<void>>();
	readonly #tabMutations = new Map<string, number>();
	readonly #pendingVersions = new Map<string, Set<{ version: number }>>();
	readonly #generations = new Map<string, symbol>();
	readonly #stopExecutorBinding: () => void;
	#mutationVersion = 0;
	#initialized = false;
	#destroyed = false;

	constructor(deps: BrowserTabRegistryDeps) {
		this.#deps = deps;
		this.#api = deps.api ?? browserTabsApi;
		this.#transport = (deps.createTransport ?? ((options) => new BrowserTransport(options)))({
			connection: deps.connection,
			onEvent: (message) => this.#handleEvent(message),
			onFrame: (frame) => this.#handleFrame(frame),
			onReconnected: () => {
				for (const viewers of this.#sinks.values()) {
					viewers.delivery = 'waiting';
					for (const viewer of viewers) viewer.resized?.(null);
				}
				this.#relistKnownExecutors();
			},
		});
		this.#stopExecutorBinding = deps.executors.onChanged(() => this.#reconcileExecutors());
	}

	#hosts = $derived.by(() => {
		const counts = new Map<string, number>();
		for (const { ref } of Object.values(this.#tabs))
			counts.set(ref.executorId, (counts.get(ref.executorId) ?? 0) + 1);
		return executorServiceHosts(this.#deps.executors.executors, {
			supports: (executor) => executor.executorServices.browser,
			isFull: (id) => (counts.get(id) ?? 0) >= (this.#inventories[id]?.maxTabs ?? BROWSER_MAX_TABS),
		});
	});

	#hostOrder = $derived(new Map(this.#hosts.map((host, index) => [host.id, index])));

	#orderedTabs = $derived(
		Object.values(this.#tabs).sort(
			(left, right) =>
				(this.#hostOrder.get(left.ref.executorId) ?? Number.MAX_SAFE_INTEGER) -
					(this.#hostOrder.get(right.ref.executorId) ?? Number.MAX_SAFE_INTEGER) ||
				left.tab.createdAtMs - right.tab.createdAtMs,
		),
	);

	get hosts(): readonly ExecutorServiceHost[] {
		return this.#hosts;
	}

	get hasRemoteHosts(): boolean {
		return hasRemoteServiceHosts(this.#hosts);
	}

	canCreate(executorId: string): boolean {
		return canCreateOnServiceHost(this.#hosts, executorId);
	}

	get orderedTabs(): readonly BrowserTabEntry[] {
		return this.#orderedTabs;
	}

	get previewStatus() {
		return this.#transport.previewStatus;
	}

	get streamConnected(): boolean {
		return this.#transport.connected;
	}

	executorLabel(executorId: string): string {
		return this.#deps.executors.label(executorId);
	}

	isHostReady(executorId: string): boolean {
		return this.#hosts.some((host) => host.id === executorId && host.available);
	}

	inventory(executorId: string): BrowserExecutorInventory | null {
		return this.#inventories[executorId] ?? null;
	}

	tab(ref: BrowserTabRef): BrowserTab | null {
		return this.#tabs[browserTabKey(ref)]?.tab ?? null;
	}

	closure(ref: BrowserTabRef): BrowserCloseReason | null {
		return this.#closures[browserTabKey(ref)] ?? null;
	}

	tabError(ref: BrowserTabRef): BrowserTabError | null {
		return this.#errors[browserTabKey(ref)] ?? null;
	}

	clearTabError(ref: BrowserTabRef): void {
		const key = browserTabKey(ref);
		if (!this.#errors[key]) return;
		const { [key]: _cleared, ...rest } = this.#errors;
		this.#errors = rest;
	}

	async initialize(): Promise<void> {
		this.#initialized = true;
		await Promise.allSettled(
			this.#hosts.filter((host) => host.available).map((host) => this.list(host.id)),
		);
	}

	ensureListed(executorId: string): void {
		const status = this.#inventories[executorId]?.status;
		if (status === 'ready' || status === 'loading') return;
		void this.list(executorId).catch(() => undefined);
	}

	list(executorId: string): Promise<void> {
		return this.#list(executorId, 'ordinary');
	}

	#list(executorId: string, origin: 'ordinary' | 'reconnect'): Promise<void> {
		const pending = this.#listRequests.get(executorId);
		if (pending) return pending;
		if (this.#destroyed || !this.#hasHost(executorId)) return Promise.resolve();
		const startedAt = this.#mutationVersion;
		const finish = this.#trackVersion(executorId, startedAt);
		const previous = this.#inventories[executorId];
		this.#setInventory(executorId, {
			status: 'loading',
			runtimeId: previous?.runtimeId ?? null,
			available: previous?.available ?? true,
			unavailableReason: previous?.unavailableReason ?? null,
			maxTabs: previous?.maxTabs ?? BROWSER_MAX_TABS,
			error: null,
		});
		const request = this.#api
			.list(executorId)
			.then(
				(list) => {
					if (this.#isCurrentList(executorId, request))
						this.#acceptList(executorId, list, startedAt, origin);
				},
				(error: unknown) => {
					if (!this.#isCurrentList(executorId, request)) return;
					const current = this.#inventories[executorId];
					if (current)
						this.#setInventory(executorId, {
							...current,
							status: 'failed',
							error: errorMessage(error),
						});
					throw error;
				},
			)
			.finally(() => {
				finish();
				if (this.#listRequests.get(executorId) === request) this.#listRequests.delete(executorId);
			});
		this.#listRequests.set(executorId, request);
		return request;
	}

	async open(executorId: string, url: string | null = null): Promise<BrowserTabRef> {
		if (!this.canCreate(executorId))
			throw new Error(m.browser_host_unavailable({ executor: this.executorLabel(executorId) }));
		return this.#applyReply(executorId, this.#api.open({ executorId, url, viewport: null }));
	}

	async navigate(ref: BrowserTabRef, navigation: BrowserNavigation): Promise<void> {
		await this.#applyReply(ref.executorId, this.#api.navigate({ ...ref, navigation }));
	}

	async control(ref: BrowserTabRef, action: BrowserControlAction): Promise<void> {
		await this.#applyReply(ref.executorId, this.#api.control({ ...ref, action }));
	}

	async answerDialog(
		ref: BrowserTabRef,
		dialogId: string,
		accept: boolean,
		promptText: string | null,
	): Promise<void> {
		await this.#applyReply(
			ref.executorId,
			this.#api.dialog({ ...ref, dialogId, accept, promptText }),
		);
	}

	async close(ref: BrowserTabRef): Promise<void> {
		await this.#guard(ref.executorId, this.#api.close({ ...ref }));
		this.#removeTab(ref, 'closed');
	}

	attachViewer(
		ref: BrowserTabRef,
		sink: BrowserFrameSink,
		resized?: ResizeListener,
		refreshed?: Viewer['refreshed'],
	): () => void {
		const key = browserTabKey(ref);
		const viewer: Viewer = { sink, resized, refreshed };
		let sinks = this.#sinks.get(key);
		if (!sinks) {
			sinks = new TabViewers();
			this.#sinks.set(key, sinks);
		}
		sinks.add(viewer);
		if (sinks.delivery === 'idle') {
			sinks.delivery = 'waiting';
			this.#transport.watch(ref);
		} else if (sinks.delivery !== 'waiting') {
			viewer.replay = ref;
		}
		let attached = true;
		return () => {
			if (!attached) return;
			attached = false;
			const current = this.#sinks.get(key);
			if (!current?.delete(viewer)) return;
			viewer.release?.();
			if (current.size > 0) return;
			this.#sinks.delete(key);
			this.#transport.unwatch(ref.executorId, ref.tabId);
		};
	}

	release(ref: BrowserTabRef): void {
		const key = browserTabKey(ref);
		if (this.#closures[key]) {
			const { [key]: _released, ...rest } = this.#closures;
			this.#closures = rest;
		}
		this.clearTabError(ref);
	}

	sendInput(ref: BrowserTabRef, event: BrowserInputEvent): boolean {
		return this.#transport.sendInput(ref, event);
	}

	resize(ref: BrowserTabRef, viewport: BrowserViewport, resizeId: string): boolean {
		return this.#transport.resize(ref, viewport, resizeId);
	}

	destroy(): void {
		if (this.#destroyed) return;
		this.#destroyed = true;
		this.#stopExecutorBinding();
		this.#transport.destroy();
		for (const key of this.#sinks.keys()) this.#releaseViewers(key);
		this.#listRequests.clear();
		this.#tabMutations.clear();
		this.#pendingVersions.clear();
		this.#generations.clear();
	}

	#isCurrentList(executorId: string, request: Promise<void>): boolean {
		return (
			!this.#destroyed &&
			this.#listRequests.get(executorId) === request &&
			this.#hasHost(executorId)
		);
	}

	#hasHost(executorId: string): boolean {
		return this.#hosts.some((host) => host.id === executorId);
	}

	async #guard<T>(executorId: string, request: Promise<T>): Promise<T> {
		try {
			return await request;
		} catch (error) {
			if (
				error instanceof ApiError &&
				(error.errorCode === 'BROWSER_RUNTIME_CHANGED' ||
					error.errorCode === 'BROWSER_TAB_NOT_FOUND')
			)
				void this.list(executorId).catch(() => undefined);
			throw error;
		}
	}

	#acceptList(executorId: string, list: BrowserList, startedAt: number, origin: 'ordinary' | 'reconnect'): void {
		this.#generations.delete(executorId);
		const previousRuntime = this.#inventories[executorId]?.runtimeId ?? null;
		if (previousRuntime !== null && previousRuntime !== list.runtimeId)
			this.#retireRuntime(executorId, previousRuntime);
		const listed = new Map(
			list.tabs.map((tab) => {
				const ref = { executorId, runtimeId: list.runtimeId, tabId: tab.tabId };
				return [browserTabKey(ref), { ref, tab }] as const;
			}),
		);
		const next: Record<string, BrowserTabEntry> = {};
		for (const [key, entry] of Object.entries(this.#tabs)) {
			if (entry.ref.executorId !== executorId) next[key] = entry;
			else if ((this.#tabMutations.get(key) ?? 0) > startedAt) next[key] = entry;
		}
		for (const [key, entry] of listed) {
			if ((this.#tabMutations.get(key) ?? 0) > startedAt) continue;
			next[key] = entry;
		}
		const removed = Object.values(this.#tabs).filter((entry) => !next[browserTabKey(entry.ref)]);
		this.#tabs = next;
		if (origin === 'reconnect') {
			for (const [key, entry] of listed) {
				if (next[key] !== entry) continue;
				for (const viewer of this.#sinks.get(key) ?? []) viewer.refreshed?.(entry.tab.viewport);
			}
		}
		for (const { ref } of removed) {
			this.#forgetTabState(browserTabKey(ref));
			this.#detachViewers(ref);
		}
		for (const [key, version] of this.#tabMutations) {
			if (version <= startedAt && key.startsWith(`${encodeURIComponent(executorId)}/`))
				this.#tabMutations.delete(key);
		}
		this.#setInventory(executorId, {
			status: 'ready',
			runtimeId: list.runtimeId,
			available: list.available,
			unavailableReason: list.unavailableReason,
			maxTabs: list.maxTabs,
			error: null,
		});
	}

	async #applyReply(
		executorId: string,
		request: Promise<BrowserTabResponse>,
	): Promise<BrowserTabRef> {
		const generation = this.#generations.get(executorId) ?? Symbol();
		this.#generations.set(executorId, generation);
		const version = this.#mutationVersion;
		const finish = this.#trackVersion(executorId, version);
		try {
			const response = await this.#guard(executorId, request);
			const ref = { executorId, runtimeId: response.runtimeId, tabId: response.tab.tabId };
			if (this.#generations.get(executorId) !== generation || !this.#hasHost(executorId))
				return ref;
			if ((this.#tabMutations.get(browserTabKey(ref)) ?? 0) > version) return ref;
			this.#adoptRuntime(executorId, response.runtimeId);
			this.#upsertTab(ref, response.tab);
			return ref;
		} finally {
			finish();
		}
	}

	#handleEvent(message: BrowserTabEventMessage): void {
		if (this.#destroyed || message.executorId === null || !this.#hasHost(message.executorId))
			return;
		switch (message.type) {
			case 'browser-resize-result': {
				if (!message.runtimeId) return;
				const key = browserTabKey({ ...message, runtimeId: message.runtimeId });
				for (const viewer of this.#sinks.get(key) ?? []) {
					if (!viewer.resized?.(message)) continue;
					if (!message.ok && !message.retryable && message.code && message.message) {
						this.#handleStreamError(
							{
								type: 'browser-error',
								executorId: message.executorId,
								tabId: message.tabId,
								code: message.code,
								message: message.message,
							},
							message.executorId,
						);
					}
					break;
				}
				return;
			}
			case 'browser-tab-updated': {
				this.#adoptRuntime(message.executorId, message.runtimeId);
				this.#upsertTab(
					{
						executorId: message.executorId,
						runtimeId: message.runtimeId,
						tabId: message.tab.tabId,
					},
					message.tab,
				);
				return;
			}
			case 'browser-tab-closed':
				this.#removeTab(
					{ executorId: message.executorId, runtimeId: message.runtimeId, tabId: message.tabId },
					message.reason,
				);
				return;
			case 'browser-runtime-changed':
				this.#generations.delete(message.executorId);
				this.#listRequests.delete(message.executorId);
				void this.list(message.executorId).catch(() => undefined);
				return;
			case 'browser-error':
				this.#handleStreamError(message, message.executorId);
				return;
		}
	}

	#handleStreamError(
		message: Extract<BrowserTabEventMessage, { type: 'browser-error' }>,
		executorId: string,
	): void {
		if (message.code === 'BROWSER_RUNTIME_CHANGED' || message.code === 'BROWSER_TAB_NOT_FOUND') {
			this.#listRequests.delete(executorId);
			void this.list(executorId).catch(() => undefined);
		}
		if (message.tabId === null) return;
		const entry = Object.values(this.#tabs).find(
			(candidate) =>
				candidate.ref.executorId === executorId && candidate.ref.tabId === message.tabId,
		);
		if (!entry) return;
		this.#errors = {
			...this.#errors,
			[browserTabKey(entry.ref)]: { code: message.code, message: message.message },
		};
	}

	#handleFrame(frame: ViewerFrame): void {
		const key = browserTabKey(frame);
		const sinks = this.#sinks.get(key);
		if (!sinks?.size) return frame.consume();
		const pending = new Set(sinks);
		sinks.delivery = pending;
		for (const viewer of pending) {
			viewer.replay = undefined;
			viewer.release?.();
			const consume = () => {
				if (!pending.delete(viewer)) return;
				if (viewer.release === consume) viewer.release = undefined;
				if (pending.size) return;
				if (sinks.delivery !== pending || this.#sinks.get(key) !== sinks) return frame.consume();
				sinks.delivery = frame.isCurrent() ? 'idle' : 'waiting';
				frame.consume();
				if (sinks.delivery !== 'idle') return;
				for (const peer of sinks) {
					if (!peer.replay) continue;
					sinks.delivery = 'waiting';
					this.#transport.watch(peer.replay);
					break;
				}
			};
			if (!sinks.has(viewer)) {
				consume();
				continue;
			}
			viewer.release = consume;
			try {
				viewer.sink({
					...frame,
					isCurrent: () => viewer.release === consume && frame.isCurrent(),
					consume,
				});
			} catch {
				consume();
			}
		}
	}

	#adoptRuntime(executorId: string, runtimeId: string): void {
		const inventory = this.#inventories[executorId];
		if (!inventory) {
			this.#setInventory(executorId, {
				status: 'loading',
				runtimeId,
				available: true,
				unavailableReason: null,
				maxTabs: BROWSER_MAX_TABS,
				error: null,
			});
			void this.list(executorId).catch(() => undefined);
			return;
		}
		if (inventory.runtimeId === runtimeId) return;
		if (inventory.runtimeId !== null) this.#retireRuntime(executorId, inventory.runtimeId);
		this.#setInventory(executorId, { ...inventory, runtimeId });
	}

	#retireRuntime(executorId: string, runtimeId: string): void {
		this.#generations.delete(executorId);
		this.#listRequests.delete(executorId);
		for (const entry of Object.values(this.#tabs)) {
			if (entry.ref.executorId === executorId && entry.ref.runtimeId === runtimeId)
				this.#removeTab(entry.ref, 'browser-exited');
		}
		this.#transport.forgetWatches(
			(target) => target.executorId === executorId && target.runtimeId === runtimeId,
		);
	}

	#upsertTab(ref: BrowserTabRef, tab: BrowserTab): void {
		const key = browserTabKey(ref);
		this.#tabs = { ...this.#tabs, [key]: { ref, tab } };
		this.#recordMutation(ref.executorId, key);
		if (this.#closures[key]) {
			const { [key]: _reopened, ...rest } = this.#closures;
			this.#closures = rest;
		}
	}

	#removeTab(ref: BrowserTabRef, reason: BrowserCloseReason): void {
		const key = browserTabKey(ref);
		this.#recordMutation(ref.executorId, key);
		if (this.#tabs[key]) {
			const { [key]: _removed, ...rest } = this.#tabs;
			this.#tabs = rest;
		}
		this.#forgetTabState(key);
		const closures = Object.entries(this.#closures).filter(([existing]) => existing !== key);
		closures.push([key, reason]);
		this.#closures = Object.fromEntries(closures.slice(-MAX_CLOSURE_RECORDS));
		this.#detachViewers(ref);
	}

	#releaseViewers(key: string): boolean {
		const viewers = this.#sinks.get(key);
		if (!viewers) return false;
		this.#sinks.delete(key);
		for (const viewer of viewers) viewer.release?.();
		viewers.clear();
		return true;
	}

	#detachViewers(ref: BrowserTabRef): void {
		if (!this.#releaseViewers(browserTabKey(ref))) return;
		this.#transport.unwatch(ref.executorId, ref.tabId);
	}

	#forgetTabState(key: string): void {
		if (!this.#errors[key]) return;
		const { [key]: _forgotten, ...rest } = this.#errors;
		this.#errors = rest;
	}

	#trackVersion(executorId: string, version: number): () => void {
		const pending = this.#pendingVersions.get(executorId) ?? new Set<{ version: number }>();
		this.#pendingVersions.set(executorId, pending);
		const token = { version };
		pending.add(token);
		return () => {
			if (this.#pendingVersions.get(executorId) !== pending) return;
			pending.delete(token);
			if (!pending.size) this.#pendingVersions.delete(executorId);
			const oldest = pending.values().next().value?.version ?? this.#mutationVersion;
			const prefix = `${encodeURIComponent(executorId)}/`;
			for (const [key, changed] of this.#tabMutations)
				if (changed <= oldest && key.startsWith(prefix)) this.#tabMutations.delete(key);
		};
	}

	#recordMutation(executorId: string, key: string): void {
		if (!this.#pendingVersions.has(executorId)) return;
		this.#mutationVersion += 1;
		this.#tabMutations.set(key, this.#mutationVersion);
	}

	#setInventory(executorId: string, inventory: BrowserExecutorInventory): void {
		this.#inventories = { ...this.#inventories, [executorId]: inventory };
	}

	#relistKnownExecutors(): void {
		this.#generations.clear();
		this.#listRequests.clear();
		this.#pendingVersions.clear();
		this.#tabMutations.clear();
		for (const executorId of Object.keys(this.#inventories)) {
			if (this.isHostReady(executorId)) void this.#list(executorId, 'reconnect').catch(() => undefined);
		}
	}

	#reconcileExecutors(): void {
		if (this.#destroyed) return;
		const hostIds = new Set(this.#hosts.map((host) => host.id));
		for (const executorId of new Set([
			...Object.keys(this.#inventories),
			...this.#generations.keys(),
		])) {
			if (!hostIds.has(executorId)) this.#removeExecutor(executorId);
		}
		if (!this.#initialized) return;
		for (const host of this.#hosts) {
			const status = this.#inventories[host.id]?.status;
			if (host.available && (status === undefined || status === 'failed'))
				void this.list(host.id).catch(() => undefined);
		}
	}

	#removeExecutor(executorId: string): void {
		this.#pendingVersions.delete(executorId);
		this.#generations.delete(executorId);
		const prefix = `${encodeURIComponent(executorId)}/`;
		const keep = <T>(record: Record<string, T>) =>
			Object.fromEntries(Object.entries(record).filter(([key]) => !key.startsWith(prefix)));
		this.#tabs = keep(this.#tabs);
		this.#closures = keep(this.#closures);
		this.#errors = keep(this.#errors);
		const { [executorId]: _removed, ...inventories } = this.#inventories;
		this.#inventories = inventories;
		this.#listRequests.delete(executorId);
		for (const key of [...this.#tabMutations.keys()])
			if (key.startsWith(prefix)) this.#tabMutations.delete(key);
		for (const key of [...this.#sinks.keys()]) if (key.startsWith(prefix)) this.#releaseViewers(key);
		this.#transport.forgetWatches((target) => target.executorId === executorId);
	}
}
