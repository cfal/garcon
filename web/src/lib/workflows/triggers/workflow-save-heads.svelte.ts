import type { WorkflowDefinition } from '$shared/workflow-types';
import { workflowDefinitionApi } from '../definitions/workflow-definition-api.js';
import type { WorkflowDefinitionApi } from '../definitions/workflow-definition-browser.svelte.js';

export type WorkflowSaveHeadStatus = 'checking' | 'current' | 'earlier' | 'unavailable';
export type WorkflowSaveHeadReviewStatus = WorkflowSaveHeadStatus | 'stale';

type SaveHeadState = 'loading' | 'ready' | 'failed';
type LookupKind = 'load' | 'refresh';

interface SaveHeadEntry {
	readonly state: SaveHeadState;
	readonly head: WorkflowDefinition | null;
	readonly stale: boolean;
}

interface TrailingRefresh {
	readonly promise: Promise<WorkflowDefinition | null>;
	readonly resolve: (definition: WorkflowDefinition | null) => void;
	readonly epoch: number;
}

interface SaveHeadLookup {
	readonly definitionId: string;
	readonly controller: AbortController;
	readonly promise: Promise<WorkflowDefinition | null>;
	readonly resolve: (definition: WorkflowDefinition | null) => void;
	readonly epoch: number;
	kind: LookupKind;
	started: boolean;
	generation?: number;
	trailing?: TrailingRefresh;
}

const MAX_CONCURRENT_LOOKUPS = 2;

function newerHead(current: WorkflowDefinition, candidate: WorkflowDefinition): WorkflowDefinition {
	if (current.definitionId !== candidate.definitionId) return candidate;
	return candidate.revision >= current.revision ? candidate : current;
}

export class WorkflowSaveHeads {
	#entries = $state.raw<Readonly<Record<string, SaveHeadEntry>>>({});
	#observers = new Map<string, number>();
	#lookups = new Map<string, SaveHeadLookup>();
	#queue: SaveHeadLookup[] = [];
	#running = new Set<SaveHeadLookup>();
	#epoch = 0;
	#generation = 0;
	#disposed = false;

	constructor(private readonly api: WorkflowDefinitionApi = workflowDefinitionApi) {}

	captureCatalogPrime(): (definitions: readonly WorkflowDefinition[]) => void {
		const generation = this.#generation;
		const epoch = this.#epoch;
		return (definitions) => {
			if (this.#disposed || epoch !== this.#epoch) return;
			if (generation === this.#generation) return this.prime(definitions);
			for (const head of definitions) {
				const entry = this.#entries[head.definitionId];
				if (entry?.head && entry.head.revision >= head.revision) continue;
				this.#writeEntry(head.definitionId, {
					state: entry?.state === 'loading' ? 'loading' : 'ready',
					head,
					stale: true,
				});
			}
		};
	}

	prime(definitions: readonly WorkflowDefinition[]): void {
		if (this.#disposed) return;
		for (const definition of definitions) {
			const lookup = this.#lookups.get(definition.definitionId);
			if (lookup && (lookup.kind === 'refresh' || lookup.trailing)) {
				this.#retainPendingHead(definition.definitionId, definition);
				continue;
			}
			if (lookup && !lookup.started) this.#cancelLookup(lookup, definition);
			this.#setReady(definition.definitionId, definition);
		}
	}

	observe(definitionId: string): () => void {
		if (this.#disposed) return () => undefined;
		this.#observers.set(definitionId, (this.#observers.get(definitionId) ?? 0) + 1);
		const entry = this.#entries[definitionId];
		if ((!entry || entry.stale) && !this.#lookups.has(definitionId)) {
			void this.#startLookup(definitionId, 'load');
		}
		let released = false;
		return () => {
			if (released) return;
			released = true;
			this.#releaseObserver(definitionId);
		};
	}

	get(definitionId: string): WorkflowDefinition | null {
		if (this.#disposed) return null;
		const entry = this.#entries[definitionId];
		return entry?.state === 'ready' ? entry.head : null;
	}

	status(definitionId: string, revision: number): WorkflowSaveHeadStatus {
		const status = this.reviewStatus(definitionId, revision);
		return status === 'stale' ? 'unavailable' : status;
	}

	reviewStatus(definitionId: string, revision: number): WorkflowSaveHeadReviewStatus {
		if (this.#disposed) return 'unavailable';
		const entry = this.#entries[definitionId];
		if (!entry || entry.state === 'loading') return 'checking';
		if (entry.state === 'failed' || !entry.head) return 'unavailable';
		const head = entry.head;
		if (head.definitionId !== definitionId) return 'unavailable';
		if (head.revision === revision) return entry.stale ? 'stale' : 'current';
		return revision < head.revision ? 'earlier' : 'unavailable';
	}

	markStale(): void {
		if (this.#disposed) return;
		this.#generation += 1;
		let changed = false;
		const next: Record<string, SaveHeadEntry> = {};
		for (const [definitionId, entry] of Object.entries(this.#entries)) {
			if (entry.head !== null && !entry.stale) {
				next[definitionId] = { ...entry, stale: true };
				changed = true;
			} else {
				next[definitionId] = entry;
			}
		}
		if (changed) this.#entries = next;
	}

	isCurrent(head: WorkflowDefinition): boolean {
		return (
			this.reviewStatus(head.definitionId, head.revision) === 'current' &&
			this.get(head.definitionId)?.bundleDigest === head.bundleDigest
		);
	}

	async refreshForReview(definitionId: string): Promise<WorkflowDefinition | null> {
		const head = await this.refresh(definitionId);
		if (head && this.reviewStatus(definitionId, head.revision) === 'stale') {
			return this.refresh(definitionId);
		}
		return head;
	}

	refresh(definitionId: string): Promise<WorkflowDefinition | null> {
		if (this.#disposed) return Promise.resolve(null);
		const existing = this.#lookups.get(definitionId);
		if (!existing) return this.#startLookup(definitionId, 'refresh');
		if (!existing.started) {
			if (existing.kind === 'load') {
				existing.kind = 'refresh';
				this.#writeEntry(definitionId, {
					state: 'loading',
					head: this.#entries[definitionId]?.head ?? null,
					stale: false,
				});
			}
			return existing.promise;
		}
		if (existing.trailing) return existing.trailing.promise;
		const deferred = Promise.withResolvers<WorkflowDefinition | null>();
		existing.trailing = {
			promise: deferred.promise,
			resolve: deferred.resolve,
			epoch: this.#epoch,
		};
		this.#writeEntry(definitionId, {
			state: 'loading',
			head: this.#entries[definitionId]?.head ?? null,
			stale: false,
		});
		return deferred.promise;
	}

	invalidate(): void {
		if (this.#disposed) return;
		this.#epoch += 1;
		const pending = [...this.#lookups.values()];
		this.#lookups.clear();
		this.#queue = [];
		this.#running.clear();
		for (const lookup of pending) {
			lookup.controller.abort();
			lookup.resolve(null);
			const trailing = lookup.trailing;
			lookup.trailing = undefined;
			trailing?.resolve(null);
		}
		this.#entries = {};
		for (const definitionId of this.#observers.keys()) {
			void this.#startLookup(definitionId, 'load');
		}
	}

	dispose(): void {
		if (this.#disposed) return;
		this.#disposed = true;
		this.#epoch += 1;
		const pending = [...this.#lookups.values()];
		this.#lookups.clear();
		this.#queue = [];
		this.#running.clear();
		this.#observers.clear();
		for (const lookup of pending) {
			lookup.controller.abort();
			lookup.resolve(null);
			const trailing = lookup.trailing;
			lookup.trailing = undefined;
			trailing?.resolve(null);
		}
		this.#entries = {};
	}

	#startLookup(definitionId: string, kind: LookupKind): Promise<WorkflowDefinition | null> {
		const deferred = Promise.withResolvers<WorkflowDefinition | null>();
		const lookup: SaveHeadLookup = {
			definitionId,
			controller: new AbortController(),
			promise: deferred.promise,
			resolve: deferred.resolve,
			epoch: this.#epoch,
			kind,
			started: false,
		};
		this.#lookups.set(definitionId, lookup);
		this.#writeEntry(definitionId, {
			state: 'loading',
			head: kind === 'refresh' ? (this.#entries[definitionId]?.head ?? null) : null,
			stale: false,
		});
		this.#queue.push(lookup);
		this.#pump();
		return lookup.promise;
	}

	#pump(): void {
		while (
			!this.#disposed &&
			this.#running.size < MAX_CONCURRENT_LOOKUPS &&
			this.#queue.length > 0
		) {
			const lookup = this.#queue.shift();
			if (!lookup) break;
			if (lookup.epoch !== this.#epoch || lookup.controller.signal.aborted) continue;
			lookup.started = true;
			lookup.generation = this.#generation;
			this.#running.add(lookup);
			void this.#run(lookup);
		}
	}

	async #run(lookup: SaveHeadLookup): Promise<void> {
		try {
			const page = await this.api.detail(lookup.definitionId, undefined, lookup.controller.signal);
			if (this.#disposed || lookup.epoch !== this.#epoch || lookup.controller.signal.aborted) {
				lookup.resolve(null);
				return;
			}
			const head = page.definition;
			if (head.definitionId !== lookup.definitionId) {
				throw new Error('Workflow definition lookup returned a different definition');
			}
			lookup.resolve(this.#applySuccess(lookup, head));
		} catch {
			if (this.#disposed || lookup.epoch !== this.#epoch || lookup.controller.signal.aborted) {
				lookup.resolve(null);
				return;
			}
			this.#applyFailure(lookup);
			lookup.resolve(null);
		} finally {
			this.#running.delete(lookup);
			if (this.#lookups.get(lookup.definitionId) === lookup) {
				this.#lookups.delete(lookup.definitionId);
				if (lookup.epoch === this.#epoch) this.#promoteTrailing(lookup);
			}
			if (lookup.epoch === this.#epoch) this.#pump();
		}
	}

	#promoteTrailing(lookup: SaveHeadLookup): void {
		const trailing = lookup.trailing;
		if (!trailing) return;
		lookup.trailing = undefined;
		if (this.#disposed || trailing.epoch !== this.#epoch) {
			trailing.resolve(null);
			return;
		}
		const next: SaveHeadLookup = {
			definitionId: lookup.definitionId,
			controller: new AbortController(),
			promise: trailing.promise,
			resolve: trailing.resolve,
			epoch: this.#epoch,
			kind: 'refresh',
			started: false,
		};
		this.#lookups.set(lookup.definitionId, next);
		this.#writeEntry(lookup.definitionId, {
			state: 'loading',
			head: this.#entries[lookup.definitionId]?.head ?? null,
			stale: false,
		});
		this.#queue.push(next);
	}

	#setReady(definitionId: string, candidate: WorkflowDefinition): void {
		const currentHead = this.#entries[definitionId]?.head ?? null;
		const head = currentHead ? newerHead(currentHead, candidate) : candidate;
		this.#writeEntry(definitionId, { state: 'ready', head, stale: false });
	}

	#applySuccess(lookup: SaveHeadLookup, fetched: WorkflowDefinition): WorkflowDefinition {
		const definitionId = lookup.definitionId;
		const current = this.#entries[definitionId];
		const currentHead = current?.head;
		const head = currentHead ? newerHead(currentHead, fetched) : fetched;
		const verified = currentHead && !current.stale && currentHead.revision >= fetched.revision;
		this.#writeEntry(definitionId, {
			state: lookup.trailing ? 'loading' : 'ready',
			head,
			stale: lookup.generation !== this.#generation && !verified,
		});
		return head;
	}

	#applyFailure(lookup: SaveHeadLookup): void {
		const current = this.#entries[lookup.definitionId];
		if (lookup.trailing) {
			if (current?.state !== 'loading') {
				this.#writeEntry(lookup.definitionId, {
					state: 'loading',
					head: current?.head ?? null,
					stale: false,
				});
			}
			return;
		}
		if (lookup.kind === 'load' && current?.state === 'ready') return;
		this.#writeEntry(lookup.definitionId, { state: 'failed', head: null, stale: false });
	}

	#retainPendingHead(definitionId: string, candidate: WorkflowDefinition): void {
		const current = this.#entries[definitionId];
		const currentHead = current?.head ?? null;
		const head = currentHead ? newerHead(currentHead, candidate) : candidate;
		if (current?.state === 'loading' && current.head === head && !current.stale) return;
		this.#writeEntry(definitionId, { state: 'loading', head, stale: false });
	}

	#releaseObserver(definitionId: string): void {
		const count = this.#observers.get(definitionId);
		if (count === undefined) return;
		if (count > 1) {
			this.#observers.set(definitionId, count - 1);
			return;
		}
		this.#observers.delete(definitionId);
		const lookup = this.#lookups.get(definitionId);
		if (!lookup || lookup.kind !== 'load') return;
		this.#cancelLookup(lookup, null);
		if (lookup.trailing) {
			this.#promoteTrailing(lookup);
			this.#pump();
			return;
		}
		if (this.#entries[definitionId]?.state === 'loading') this.#clearEntry(definitionId);
	}

	#cancelLookup(lookup: SaveHeadLookup, result: WorkflowDefinition | null): void {
		if (this.#lookups.get(lookup.definitionId) === lookup) {
			this.#lookups.delete(lookup.definitionId);
		}
		const index = this.#queue.indexOf(lookup);
		if (index >= 0) this.#queue.splice(index, 1);
		lookup.controller.abort();
		lookup.resolve(result);
	}

	#writeEntry(definitionId: string, entry: SaveHeadEntry): void {
		this.#entries = { ...this.#entries, [definitionId]: entry };
	}

	#clearEntry(definitionId: string): void {
		if (!(definitionId in this.#entries)) return;
		const next = { ...this.#entries };
		delete next[definitionId];
		this.#entries = next;
	}
}
