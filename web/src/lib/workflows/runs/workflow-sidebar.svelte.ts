import { untrack } from 'svelte';
import { getWorkflowSidebar } from '$lib/api/workflows.js';
import type { WorkflowSidebarResponse } from '$shared/workflow-types';

export type WorkflowSidebarRead = (
	signal: AbortSignal,
	offset?: number,
) => Promise<WorkflowSidebarResponse>;

export const WORKFLOW_SIDEBAR_RETRY_DELAYS_MS = [1_000, 2_000, 4_000, 8_000, 16_000] as const;

const HISTORY_REFRESH_DELAY_MS = 1000;
const REGISTRY_REFRESH_INTERVAL_MS = 250;

class HistoryPass {
	readonly seen = new Set<string>();
	nextPublication: number;
	offset = 0;
	readonly start: number;
	revision: number;

	constructor(
		first: WorkflowSidebarResponse,
		readonly registryEpoch: number,
	) {
		this.nextPublication = first.runs.length * 2;
		this.start = first.revision;
		this.revision = first.revision;
		this.append(first);
	}

	append(page: WorkflowSidebarResponse): void {
		const previousSize = this.seen.size;
		for (const run of page.runs) this.seen.add(run.runId);
		if (
			page.hasMoreTerminal &&
			(!page.runs.length || (page.revision === this.revision && this.seen.size === previousSize))
		)
			throw new Error('Workflow history cursor did not advance');
		this.offset += page.runs.length;
		this.revision = page.revision;
	}
}

class SidebarRoster {
	readonly #members;
	readonly #pinned;
	readonly #rows = new Map<string, WorkflowSidebarResponse['runs'][number]>();

	constructor(
		private readonly head: WorkflowSidebarResponse,
		previous: WorkflowSidebarResponse | null,
	) {
		this.#members = head.runIds && new Set(head.runIds);
		this.#pinned = new Set(head.orders.pinned);
		this.merge(head.runs);
		for (const run of previous?.runs ?? []) {
			if (!this.#rows.has(run.runId)) this.#put(run);
		}
	}

	#put(run: WorkflowSidebarResponse['runs'][number]): void {
		if (this.#members && !this.#members.has(run.runId)) return;
		const isPinned = this.#pinned.has(run.runId);
		this.#rows.set(run.runId, isPinned === run.isPinned ? run : { ...run, isPinned });
	}

	merge(runs: WorkflowSidebarResponse['runs']): void {
		for (const run of runs) this.#put(run);
	}

	publish(complete: boolean, seen?: ReadonlySet<string>): WorkflowSidebarResponse {
		if (!this.#members && seen) {
			for (const id of this.#rows.keys()) if (!seen.has(id)) this.#rows.delete(id);
		}
		return {
			...this.head,
			runs: Array.from(this.#rows.values()),
			hasMoreTerminal: this.#members ? this.#rows.size !== this.#members.size : !complete,
		};
	}
}

interface RunSurfaces {
	openRunIds(): string[];
	closeRun(runId: string): void;
}

export class WorkflowSidebar {
	#surfaces: RunSurfaces | null = null;
	#queuedOrder: PromiseWithResolvers<boolean> | null = null;
	#readingOrder: PromiseWithResolvers<boolean> | null = null;
	#historyTimer: ReturnType<typeof setTimeout> | null = null;
	#refreshHistory = true;
	#nextRegistryRead = 0;
	#registryEpoch = 0;
	#registryQueued = false;
	#ownershipPending = $state(false);
	#detailRevision: number | null = null;
	#snapshot = $state.raw<WorkflowSidebarResponse | null>(null);
	#loading = $state(false);
	#stale = $state(false);
	#failed = $state(false);
	#generation = $state(0);
	#ownerGeneration = $state(0);

	#owner: string | null = null;
	#connected = false;
	#hasConnected = false;
	#visible = false;
	#disposed = false;
	#lastApplied: number | null = null;
	#maxWanted: number | null = null;
	#dirty = false;
	#forceEpoch = 0;
	#readEpoch = 0;
	#inFlight: Promise<void> | null = null;
	#request: AbortController | null = null;
	#retryTimer: ReturnType<typeof setTimeout> | null = null;
	#retryAttempt = 0;

	constructor(private readonly read: WorkflowSidebarRead = getWorkflowSidebar) {}

	bindRunSurfaces(surfaces: RunSurfaces): void {
		this.#surfaces = surfaces;
	}

	get snapshot(): WorkflowSidebarResponse | null {
		return this.#snapshot;
	}

	get loading(): boolean {
		return this.#loading;
	}

	get stale(): boolean {
		return this.#stale;
	}

	get ownershipPending(): boolean {
		return this.#ownershipPending;
	}

	get failed(): boolean {
		return this.#failed;
	}

	get generation(): number {
		return this.#generation;
	}

	get ownerGeneration(): number {
		return this.#ownerGeneration;
	}

	setOwner(owner: string | null): void {
		if (this.#disposed || owner === this.#owner) return;
		this.#cancelRead();
		this.#clearRetry();
		this.#nextRegistryRead = 0;
		this.#registryQueued = false;
		this.#ownershipPending = false;
		this.#detailRevision = null;
		this.#owner = owner;
		this.#generation += 1;
		this.#ownerGeneration += 1;
		this.#lastApplied = null;
		this.#maxWanted = null;
		this.#retryAttempt = 0;
		this.#refreshHistory = true;
		this.#forceEpoch += 1;
		this.#snapshot = null;
		this.#failed = false;
		this.#stale = false;
		if (owner === null) {
			this.#dirty = false;
			return;
		}
		this.#dirty = true;
		if (this.#gated) this.#pump();
	}

	setConnected(connected: boolean): void {
		if (this.#disposed || connected === this.#connected) return;
		if (!connected) {
			this.#connected = false;
			this.#cancelRead();
			this.#clearRetry();
			if (this.#owner !== null) {
				this.#dirty = true;
				this.#stale = true;
				if (this.#snapshot?.runs.length) this.#ownershipPending = true;
			}
			return;
		}
		this.#connected = true;
		const reconnecting = this.#hasConnected;
		this.#hasConnected = true;
		if (this.#owner === null) return;
		if (reconnecting) {
			this.#generation += 1;
			this.#lastApplied = null;
			this.#maxWanted = null;
		}
		this.#clearRetry();
		this.#retryAttempt = 0;
		this.#refreshHistory = true;
		this.#forceEpoch += 1;
		this.#dirty = true;
		if (this.#gated) this.#pump();
	}

	setVisible(visible: boolean): void {
		if (this.#disposed || visible === this.#visible) return;
		this.#visible = visible;
		if (this.#owner === null) return;
		if (!visible) {
			this.#cancelOrders();
			this.#clearHistoryTimer();
			this.#clearRetry();
			return;
		}
		this.#clearRetry();
		this.#retryAttempt = 0;
		this.#refreshHistory = true;
		this.#forceEpoch += 1;
		this.#dirty = true;
		if (this.#gated) this.#pump();
	}

	invalidate(revision: number): void {
		if (this.#disposed || this.#owner === null) return;
		if (!Number.isSafeInteger(revision) || revision < 0) return;
		if (this.#lastApplied !== null && revision <= this.#lastApplied) return;
		if (this.#maxWanted !== null && revision <= this.#maxWanted) return;
		this.#maxWanted = revision;
		this.#dirty = true;
		if (!this.#gated || this.#retryTimer !== null) {
			this.#stale = true;
			return;
		}
		if (this.#inFlight !== null) return;
		this.#retryAttempt = 0;
		this.#pump();
	}

	refreshRegistry(): void {
		if (this.#disposed || this.#owner === null || this.#registryQueued) return;
		if (!this.#loading && !this.#snapshot?.runs.length && !this.#snapshot?.hasMoreTerminal) return;
		this.#registryEpoch += 1;
		if (this.#ownershipPending && this.#historyTimer !== null) return;
		this.#ownershipPending = true;
		if (this.#request || this.#retryTimer !== null || !this.#gated) return;
		const delay = this.#nextRegistryRead - performance.now();
		if (delay > 0 && !this.#loading) {
			this.#scheduleHistoryRefresh(delay);
			return;
		}
		this.#registryQueued = true;
		this.#dirty = true;
		queueMicrotask(() => {
			if (this.#registryQueued) this.#pump();
		});
	}

	refreshOrder(): Promise<boolean> {
		if (!this.#snapshot?.runs.length && !this.#loading) return Promise.resolve(true);
		if (!this.#gated) return Promise.resolve(false);
		if (this.#queuedOrder) return this.#queuedOrder.promise;
		const request = Promise.withResolvers<boolean>();
		this.#queuedOrder = request;
		this.#forceEpoch += 1;
		this.#dirty = true;
		queueMicrotask(() => {
			if (this.#queuedOrder === request) this.#pump();
		});
		return request.promise;
	}

	#finishOrder(accepted: boolean): void {
		this.#readingOrder?.resolve(accepted);
		this.#readingOrder = null;
	}

	#cancelOrders(): void {
		this.#finishOrder(false);
		this.#queuedOrder?.resolve(false);
		this.#queuedOrder = null;
	}

	retry(): void {
		if (this.#disposed || this.#owner === null) return;
		this.#clearRetry();
		this.#retryAttempt = 0;
		this.#refreshHistory = true;
		this.#forceEpoch += 1;
		this.#dirty = true;
		if (!this.#gated) {
			this.#stale = true;
			return;
		}
		this.#pump();
	}

	dispose(): void {
		if (this.#disposed) return;
		this.#disposed = true;
		this.#surfaces = null;
		this.#cancelRead();
		this.#clearRetry();
		this.#owner = null;
		this.#connected = false;
		this.#visible = false;
		this.#snapshot = null;
		this.#loading = false;
		this.#ownershipPending = false;
		this.#stale = false;
		this.#failed = false;
		this.#lastApplied = null;
		this.#maxWanted = null;
		this.#dirty = false;
		this.#retryAttempt = 0;
	}

	get #gated(): boolean {
		return !this.#disposed && this.#owner !== null && this.#visible && this.#connected;
	}

	#pump(): void {
		if (this.#inFlight !== null || !this.#gated || !this.#dirty) return;
		const epoch = this.#readEpoch;
		this.#loading = true;
		const run = this.#runPump(epoch).finally(() => {
			if (this.#inFlight === run) {
				this.#inFlight = null;
				this.#loading = false;
				this.#request = null;
				if (this.#queuedOrder || this.#registryQueued) this.#pump();
			}
		});
		this.#inFlight = run;
	}

	async #runPump(epoch: number): Promise<void> {
		let history: HistoryPass | null = null;
		while (this.#gated && this.#dirty && epoch === this.#readEpoch) {
			this.#clearRetry();
			const owner = this.#owner;
			const generation = this.#generation;
			const force = this.#forceEpoch;
			this.#readingOrder = this.#queuedOrder;
			this.#queuedOrder = null;
			const baseline = this.#lastApplied;
			const registryEpoch = this.#registryEpoch;
			const refreshHistory = this.#refreshHistory || this.#registryQueued;
			this.#registryQueued = false;
			this.#refreshHistory = false;
			this.#dirty = false;
			this.#failed = false;
			const controller = new AbortController();
			this.#request = controller;
			let response: WorkflowSidebarResponse;
			let paged: boolean;
			try {
				const openRunIds = untrack(() => this.#surfaces?.openRunIds());
				response = await this.read(controller.signal);
				if (
					epoch !== this.#readEpoch ||
					controller.signal.aborted ||
					owner !== this.#owner ||
					generation !== this.#generation
				)
					return;
				if (this.#ownershipPending && baseline !== null && response.revision < baseline)
					throw new Error('Outdated workflow registry response');
				if (
					openRunIds?.length &&
					response.runIds &&
					(baseline === null || response.revision >= baseline) &&
					(this.#maxWanted === null || response.revision >= this.#maxWanted) &&
					(!response.hasMoreTerminal || response.runs.length > 0)
				) {
					const members = new Set(response.runIds);
					for (const id of openRunIds) {
						if (!members.has(id)) this.#surfaces?.closeRun(id);
					}
				}
				paged = response.hasMoreTerminal;
				if (!response.hasMoreTerminal || (baseline !== null && response.revision < baseline))
					history = null;
				if (!response.hasMoreTerminal && response.runIds) {
					response = new SidebarRoster(response, null).publish(true);
				} else if (
					response.hasMoreTerminal &&
					(baseline === null || response.revision >= baseline)
				) {
					if (!response.runs.length) throw new Error('Empty workflow history page');
					const hasTail = (this.#snapshot?.runs.length ?? 0) > response.runs.length;
					const completeTail =
						!this.#snapshot?.hasMoreTerminal &&
						baseline === response.revision &&
						hasTail &&
						!history &&
						!refreshHistory;
					const roster = new SidebarRoster(response, this.#snapshot);
					this.#snapshot = roster.publish(completeTail);
					this.#finishOrder(true);
					this.#lastApplied = response.revision;
					this.#stale = false;
					const responseHead = response;
					response = this.#snapshot;
					if (history || refreshHistory || !hasTail) {
						this.#clearHistoryTimer();
						if (!history && this.#ownershipPending)
							this.#nextRegistryRead = performance.now() + REGISTRY_REFRESH_INTERVAL_MS;
						history ??= new HistoryPass(responseHead, registryEpoch);
						while (this.#gated) {
							const page = await this.read(controller.signal, history.offset);
							controller.signal.throwIfAborted();
							if (!this.#gated || page.revision < Math.max(response.revision, history.revision)) {
								history = null;
								break;
							}
							history.append(page);
							if (page.revision > response.revision) this.invalidate(page.revision);
							roster.merge(page.runs);
							if (
								(response.runIds || !this.#dirty) &&
								page.hasMoreTerminal &&
								history.offset < history.nextPublication &&
								!this.#queuedOrder &&
								this.#forceEpoch === force
							)
								continue;
							history.nextPublication = history.offset * 2;
							const complete = !page.hasMoreTerminal && page.revision === history.start;
							response = roster.publish(complete, complete ? history.seen : undefined);
							this.#snapshot = response;
							if (!page.hasMoreTerminal) {
								const { seen, start } = history;
								this.#detailRevision = start;
								if (
									history.registryEpoch === this.#registryEpoch &&
									!response.hasMoreTerminal &&
									response.runs.every((run) => seen.has(run.runId))
								)
									this.#ownershipPending = false;
								history = null;
							}
							if (!history || this.#dirty) break;
						}
					}
				}
			} catch {
				if (this.#request === controller) this.#request = null;
				if (
					epoch !== this.#readEpoch ||
					this.#disposed ||
					controller.signal.aborted ||
					owner !== this.#owner ||
					generation !== this.#generation
				) {
					return;
				}
				this.#clearHistoryTimer();
				this.#cancelOrders();
				this.#refreshHistory = true;
				this.#failed = true;
				this.#stale = true;
				this.#dirty = true;
				this.#scheduleRetry();
				return;
			}
			if (this.#request === controller) this.#request = null;
			if (
				epoch !== this.#readEpoch ||
				this.#disposed ||
				controller.signal.aborted ||
				owner !== this.#owner ||
				generation !== this.#generation
			) {
				return;
			}
			const forcePending = this.#forceEpoch !== force;
			const midRead = this.#dirty;
			const accepted = baseline === null || response.revision >= baseline;
			const progress = accepted && (baseline === null || response.revision > baseline);
			if (accepted) {
				if (!paged && !response.hasMoreTerminal) {
					this.#detailRevision = response.revision;
					this.#ownershipPending =
						registryEpoch !== this.#registryEpoch && response.runs.length > 0;
				}
				if (
					!history &&
					(response.hasMoreTerminal ||
						this.#ownershipPending ||
						this.#detailRevision !== response.revision)
				)
					this.#scheduleHistoryRefresh(
						!paged && this.#ownershipPending
							? REGISTRY_REFRESH_INTERVAL_MS
							: HISTORY_REFRESH_DELAY_MS,
					);
				else this.#clearHistoryTimer();
				this.#snapshot = response;
				this.#lastApplied = response.revision;
			}
			this.#finishOrder(accepted);
			const currentWanted = this.#maxWanted;
			const uncovered =
				currentWanted !== null && (this.#lastApplied === null || currentWanted > this.#lastApplied);
			if (uncovered) this.#stale = true;
			if (history || forcePending || this.#refreshHistory || (uncovered && (progress || midRead))) {
				this.#dirty = true;
				continue;
			}
			this.#dirty = false;
			this.#failed = false;
			this.#retryAttempt = 0;
			this.#stale = !accepted || uncovered;
			return;
		}
	}

	#clearHistoryTimer(): void {
		if (this.#historyTimer !== null) clearTimeout(this.#historyTimer);
		this.#historyTimer = null;
	}
	#scheduleHistoryRefresh(delay = HISTORY_REFRESH_DELAY_MS): void {
		if (!this.#gated || this.#historyTimer !== null) return;
		this.#historyTimer = setTimeout(() => {
			this.#historyTimer = null;
			if (!this.#gated) return;
			this.#refreshHistory = true;
			this.#dirty = true;
			this.#pump();
		}, delay);
	}

	#scheduleRetry(): void {
		if (!this.#gated || this.#retryTimer !== null) return;
		if (this.#retryAttempt >= WORKFLOW_SIDEBAR_RETRY_DELAYS_MS.length) return;
		const delay = WORKFLOW_SIDEBAR_RETRY_DELAYS_MS[this.#retryAttempt];
		this.#retryAttempt += 1;
		this.#retryTimer = setTimeout(() => {
			this.#retryTimer = null;
			if (!this.#gated || !this.#dirty) return;
			this.#pump();
		}, delay);
	}

	#clearRetry(): void {
		if (this.#retryTimer === null) return;
		clearTimeout(this.#retryTimer);
		this.#retryTimer = null;
	}

	#cancelRead(): void {
		this.#cancelOrders();
		this.#clearHistoryTimer();
		this.#readEpoch += 1;
		const controller = this.#request;
		this.#request = null;
		controller?.abort();
		this.#inFlight = null;
		this.#loading = false;
	}
}
