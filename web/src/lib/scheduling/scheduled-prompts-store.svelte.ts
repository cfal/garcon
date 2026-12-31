import { untrack } from 'svelte';
import * as m from '$lib/paraglide/messages.js';
import { CatalogRefresh, runCatalogLoad } from '$lib/stores/catalog-refresh.js';
import { ApiError, ApiMutationOutcomeUnknownError } from '$lib/api/client.js';
import {
	createScheduledPrompt,
	getScheduledPrompts,
	getScheduledPromptsSummary,
	removeScheduledPrompt,
	setScheduledPromptEnabled,
	reorderScheduledPrompts,
	updateScheduledPrompt,
} from '$lib/api/scheduled-prompts.js';
import type {
	ScheduledPrompt,
	ScheduledPromptCounts,
	ScheduledPromptDefinitionInput,
	ScheduledPromptsSummary,
	ScheduledPromptsSnapshot,
} from '$shared/scheduled-prompts';

export type ScheduledPromptsStatus = 'idle' | 'loading' | 'ready' | 'error';
export type ScheduledPromptMoveDirection = 'up' | 'down' | 'top' | 'bottom';

export interface ScheduledPromptsStoreDeps {
	get?: typeof getScheduledPrompts;
	getSummary?: typeof getScheduledPromptsSummary;
	create?: typeof createScheduledPrompt;
	update?: typeof updateScheduledPrompt;
	remove?: typeof removeScheduledPrompt;
	setEnabled?: typeof setScheduledPromptEnabled;
	reorder?: typeof reorderScheduledPrompts;
}

export class ScheduledPromptsStore {
	status = $state<ScheduledPromptsStatus>('idle');
	snapshot = $state<ScheduledPromptsSnapshot | null>(null);
	error = $state<string | null>(null);
	isRefreshing = $state(false);
	#loadPromise: Promise<ScheduledPromptsSnapshot> | null = null;
	#summary = $state.raw<ScheduledPromptsSummary | null>(null);
	#summaryRequested = false;
	#invalidation = 0;
	#countsReadAt = -1;
	#summaryPromise: Promise<void> | null = null;
	#workflowPromptIds = $state.raw<ReadonlySet<string>>(new Set());
	#detailReaders = $state(0);
	#detailGeneration = 0;
	readonly #refreshLoop = new CatalogRefresh(
		() => this.#detailReaders ? this.refresh() : this.#refreshSummary(),
		() => this.#detailReaders ? this.#loadPromise !== null : this.#summaryPromise !== null,
	);
	#localRevision = 0;

	constructor(private readonly deps: ScheduledPromptsStoreDeps = {}) {}

	get hasLoaded(): boolean {
		return this.snapshot !== null;
	}

	get prompts() {
		return this.snapshot?.prompts ?? [];
	}

	#promptsByChatId = $derived.by(() => {
		const groups = new Map<string, ScheduledPrompt[]>();
		for (const task of this.prompts) {
			if (task.target.type !== 'existing-chat') continue;
			const id = task.target.chatId;
			const group = groups.get(id);
			if (group) group.push(task);
			else groups.set(id, [task]);
		}
		return groups;
	});

	get promptsByChatId(): ReadonlyMap<string, readonly ScheduledPrompt[]> {
		return this.#promptsByChatId;
	}

	#countsByChatId = $derived.by(() => {
		const counts = new Map(this.#summary ? Object.entries(this.#summary.byChatId) : []);
		if (this.#summary && (!this.snapshot || !this.#detailReaders)) return counts;
		for (const [id, tasks] of this.#promptsByChatId) {
			counts.set(id, { total: tasks.length, enabled: tasks.filter(task => task.enabled).length });
		}
		return counts;
	});

	get countsByChatId(): ReadonlyMap<string, ScheduledPromptCounts> {
		return this.#countsByChatId;
	}

	isWorkflowPrompt(id: string): boolean {
		return this.#workflowPromptIds.has(id);
	}

	loadSummaryInBackground(): Promise<void> {
		this.#summaryRequested = true;
		if (this.#countsReadAt === this.#invalidation && (this.snapshot || this.#summary)) return Promise.resolve();
		return runCatalogLoad(() => this.#refreshSummary());
	}

	#refreshSummary(): Promise<void> {
		if (this.#summaryPromise) return this.#summaryPromise;
		const invalidation = this.#invalidation;
		const get = this.deps.getSummary ?? getScheduledPromptsSummary;
		this.#summaryPromise = get().then(summary => {
			if (summary.revision < (this.#summary?.revision ?? 0)) return;
			if (invalidation === this.#invalidation) this.#countsReadAt = invalidation;
			if (this.snapshot && summary.revision <= this.snapshot.revision) return;
			this.#summary = summary;
			if (!this.snapshot) return;
			if (!this.#detailReaders) this.#discardDetails();
			else if (this.#loadPromise) {
				void this.#loadPromise.then(() => {
					if (this.#detailReaders && this.detailsStale) void this.#refreshLoop.request();
				}).catch(() => {});
			} else void this.#refreshLoop.request();
		}).finally(() => {
			this.#summaryPromise = null;
		});
		return this.#summaryPromise;
	}

	watchDetails(): () => void {
		this.#detailReaders++;
		void this.loadInBackground();
		return () => { this.#detailReaders--; };
	}

	get runLog() {
		return this.snapshot?.runLog ?? [];
	}

	get detailsStale(): boolean {
		return this.snapshot !== null && this.snapshot.revision < (this.#summary?.revision ?? 0);
	}

	async ensureLoaded(): Promise<ScheduledPromptsSnapshot> {
		if (this.snapshot && !this.detailsStale) return this.snapshot;
		return this.refresh();
	}

	async #readDetails(): Promise<ScheduledPromptsSnapshot> {
		const get = this.deps.get ?? getScheduledPrompts;
		for (;;) {
			const generation = this.#detailGeneration;
			const invalidation = this.#invalidation;
			const floor = this.#summary?.revision ?? 0;
			const { snapshot, workflowPromptIds } = await get();
			if (generation !== this.#detailGeneration) {
				if (this.#detailReaders) continue;
				throw new Error(m.scheduled_prompts_load_error());
			}
			if (snapshot.revision < (this.#summary?.revision ?? 0)) {
				if (snapshot.revision >= floor) continue;
				throw new Error(m.scheduled_prompts_load_error());
			}
			if (invalidation === this.#invalidation) this.#countsReadAt = invalidation;
			return this.applySnapshot(snapshot, workflowPromptIds);
		}
	}

	async refresh(): Promise<ScheduledPromptsSnapshot> {
		if (this.#loadPromise) return this.#loadPromise;
		if (!this.snapshot) this.status = 'loading';
		else this.isRefreshing = true;
		this.error = null;
		this.#loadPromise = this.#readDetails()
			.catch((error) => {
				this.error = error instanceof Error ? error.message : m.scheduled_prompts_load_error();
				if (!this.snapshot) this.status = 'error';
				throw error;
			})
			.finally(() => {
				this.isRefreshing = false;
				this.#loadPromise = null;
			});
		return this.#loadPromise;
	}

	loadInBackground(): Promise<void> {
		return runCatalogLoad(() => this.ensureLoaded());
	}

	refreshInBackground(): Promise<void> {
		return runCatalogLoad(() => this.refresh());
	}

	#discardDetails(): void {
		this.#detailGeneration++;
		this.#localRevision++;
		this.snapshot = null;
		this.#workflowPromptIds = new Set();
		this.status = 'idle';
	}

	refreshIfLoaded(): Promise<void> {
		this.#invalidation++;
		if (!this.#detailReaders) {
			if (!this.#summaryRequested) this.#summary = null;
			else if (this.snapshot && !this.#summary) {
				this.#summary = { revision: this.snapshot.revision, byChatId: Object.fromEntries(this.countsByChatId) };
			}
			this.#discardDetails();
			if (!this.#summaryRequested) return Promise.resolve();
		}
		return untrack(() => this.#refreshLoop.request());
	}

	captureMutation() {
		const generation = this.#detailGeneration;
		return (snapshot: ScheduledPromptsSnapshot) => {
			if (generation !== this.#detailGeneration || !this.snapshot) return snapshot;
			return this.applySnapshot(snapshot);
		};
	}

	async create(definition: ScheduledPromptDefinitionInput): Promise<ScheduledPromptsSnapshot> {
		const snapshot = await this.#requireSnapshot();
		const apply = this.captureMutation();
		try {
			const create = this.deps.create ?? createScheduledPrompt;
			const result = await create({
				expectedRevision: snapshot.revision,
				scheduledPrompt: definition,
			});
			apply(result.snapshot);
			return result.snapshot;
		} catch (error) {
			if (error instanceof ApiMutationOutcomeUnknownError) {
				await this.#loadPromise?.catch(() => {});
				await this.refresh().catch(() => {});
			}
			await this.#refreshAfterConflict(error);
			throw error;
		}
	}

	async update(
		id: string,
		definition: ScheduledPromptDefinitionInput,
	): Promise<ScheduledPromptsSnapshot> {
		const snapshot = await this.#requireSnapshot();
		const apply = this.captureMutation();
		try {
			const update = this.deps.update ?? updateScheduledPrompt;
			const result = await update({
				expectedRevision: snapshot.revision,
				id,
				scheduledPrompt: definition,
			});
			apply(result.snapshot);
			return result.snapshot;
		} catch (error) {
			await this.#refreshAfterConflict(error);
			throw error;
		}
	}

	async setEnabled(id: string, enabled: boolean): Promise<ScheduledPrompt | undefined> {
		const snapshot = await this.#requireSnapshot();
		const apply = this.captureMutation();
		try {
			const setEnabled = this.deps.setEnabled ?? setScheduledPromptEnabled;
			const result = await setEnabled({ expectedRevision: snapshot.revision, id, enabled });
			apply(result.snapshot);
			return result.snapshot.prompts.find((task) => task.id === id);
		} catch (error) {
			await this.#refreshAfterConflict(error);
			throw error;
		}
	}

	async remove(id: string): Promise<ScheduledPromptsSnapshot> {
		const snapshot = await this.#requireSnapshot();
		const apply = this.captureMutation();
		try {
			const remove = this.deps.remove ?? removeScheduledPrompt;
			const result = await remove({ expectedRevision: snapshot.revision, id });
			return apply(result.snapshot);
		} catch (error) {
			await this.#refreshAfterConflict(error);
			throw error;
		}
	}

	async move(id: string, direction: ScheduledPromptMoveDirection): Promise<void> {
		const snapshot = await this.#requireSnapshot();
		const apply = this.captureMutation();
		if (this.snapshot?.revision !== snapshot.revision || this.detailsStale) throw new Error(m.scheduled_prompts_stale());
		const index = snapshot.prompts.findIndex((scheduledPrompt) => scheduledPrompt.id === id);
		const target = {
			up: index - 1,
			down: index + 1,
			top: 0,
			bottom: snapshot.prompts.length - 1,
		}[direction];
		if (index < 0 || target < 0 || target >= snapshot.prompts.length || target === index) return;
		const prompts = [...snapshot.prompts];
		const [moved] = prompts.splice(index, 1);
		prompts.splice(target, 0, moved);
		const optimisticMarker = this.#localRevision + 1;
		this.#localRevision = optimisticMarker;
		this.snapshot = { ...snapshot, prompts };
		try {
			const reorder = this.deps.reorder ?? reorderScheduledPrompts;
			const result = await reorder({
				expectedRevision: snapshot.revision,
				orderedPromptIds: prompts.map((scheduledPrompt) => scheduledPrompt.id),
			});
			apply(result.snapshot);
		} catch (error) {
			if (this.#localRevision === optimisticMarker) this.snapshot = snapshot;
			await this.#refreshAfterConflict(error);
			throw error;
		}
	}

	applySnapshot(snapshot: ScheduledPromptsSnapshot, workflowPromptIds?: readonly string[]): ScheduledPromptsSnapshot {
		if (this.snapshot && snapshot.revision < this.snapshot.revision) return this.snapshot;
		if (this.#summary && snapshot.revision < this.#summary.revision) return this.snapshot ?? snapshot;
		this.#summary = null;
		const restricted = workflowPromptIds ? new Set(workflowPromptIds) : this.#workflowPromptIds;
		this.#workflowPromptIds = new Set(snapshot.prompts.map(task => task.id).filter(id => restricted.has(id)));
		this.snapshot = snapshot;
		this.status = 'ready';
		this.error = null;
		this.#localRevision += 1;
		return snapshot;
	}

	async #requireSnapshot(): Promise<ScheduledPromptsSnapshot> {
		if (this.detailsStale) throw new Error(m.scheduled_prompts_stale());
		return this.snapshot ?? this.ensureLoaded();
	}

	async #refreshAfterConflict(error: unknown): Promise<void> {
		if (error instanceof ApiError && error.status === 409) {
			try {
				await this.refresh();
			} catch {
			}
		}
	}
}

export function createScheduledPromptsStore(
	deps?: ScheduledPromptsStoreDeps,
): ScheduledPromptsStore {
	return new ScheduledPromptsStore(deps);
}
