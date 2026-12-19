import { getWorkflowSidebar } from '$lib/api/workflows.js';
import type { WorkflowSidebarResponse } from '$shared/workflow-types';

export type WorkflowSidebarRead = (signal: AbortSignal) => Promise<WorkflowSidebarResponse>;

export const WORKFLOW_SIDEBAR_RETRY_DELAYS_MS = [1_000, 2_000, 4_000, 8_000, 16_000] as const;

export class WorkflowSidebar {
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

	get snapshot(): WorkflowSidebarResponse | null {
		return this.#snapshot;
	}

	get loading(): boolean {
		return this.#loading;
	}

	get stale(): boolean {
		return this.#stale;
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
		this.#owner = owner;
		this.#generation += 1;
		this.#ownerGeneration += 1;
		this.#lastApplied = null;
		this.#maxWanted = null;
		this.#retryAttempt = 0;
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
		this.#forceEpoch += 1;
		this.#dirty = true;
		if (this.#gated) this.#pump();
	}

	setVisible(visible: boolean): void {
		if (this.#disposed || visible === this.#visible) return;
		this.#visible = visible;
		if (this.#owner === null) return;
		if (!visible) {
			this.#clearRetry();
			return;
		}
		this.#clearRetry();
		this.#retryAttempt = 0;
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

	retry(): void {
		if (this.#disposed || this.#owner === null) return;
		this.#clearRetry();
		this.#retryAttempt = 0;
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
		this.#cancelRead();
		this.#clearRetry();
		this.#owner = null;
		this.#connected = false;
		this.#visible = false;
		this.#snapshot = null;
		this.#loading = false;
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
			}
		});
		this.#inFlight = run;
	}

	async #runPump(epoch: number): Promise<void> {
		while (this.#gated && this.#dirty && epoch === this.#readEpoch) {
			this.#clearRetry();
			const owner = this.#owner;
			const generation = this.#generation;
			const force = this.#forceEpoch;
			const baseline = this.#lastApplied;
			this.#dirty = false;
			this.#failed = false;
			const controller = new AbortController();
			this.#request = controller;
			let response: WorkflowSidebarResponse;
			try {
				response = await this.read(controller.signal);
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
				this.#snapshot = response;
				this.#lastApplied = response.revision;
			}
			const currentWanted = this.#maxWanted;
			const uncovered =
				currentWanted !== null && (this.#lastApplied === null || currentWanted > this.#lastApplied);
			if (uncovered) this.#stale = true;
			if (forcePending || (uncovered && (progress || midRead))) {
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
		this.#readEpoch += 1;
		const controller = this.#request;
		this.#request = null;
		controller?.abort();
		this.#inFlight = null;
		this.#loading = false;
	}
}
