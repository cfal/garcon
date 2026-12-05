// Root-owned state of automatic pull request review: connected repositories,
// the cross-repository inbox, and recent review runs. Server invalidations
// refresh it; revisions are comparable within a confirmed server instance.

import { untrack } from 'svelte';
import {
	abandonPullRequestReviewPost,
	connectPullRequestReviewRepository,
	getPullRequestReviews,
	postPullRequestReview,
	removePullRequestReviewRepository,
	requestPullRequestReview,
	scanPullRequestReviewRepositories,
	stopPullRequestReview,
	updatePullRequestReviewRepository,
} from '$lib/api/pull-request-reviews.js';
import { ghRepositoryIdentity } from '$shared/gh-identity';
import type {
	PullRequestReviewRepository,
	PullRequestReviewRepositoryInput,
	PullRequestReviewsSnapshot,
} from '$shared/pull-request-reviews';
import { errorMessage } from '$lib/utils/error-message.js';

export type PullRequestReviewsStatus = 'idle' | 'loading' | 'ready' | 'error';

// A requested scan that publishes no change, such as a repeated identical failure, stops showing as pending after this.
const SCAN_FEEDBACK_TIMEOUT_MS = 30_000;

export interface PullRequestReviewsApi {
	get: typeof getPullRequestReviews;
	connect: typeof connectPullRequestReviewRepository;
	update: typeof updatePullRequestReviewRepository;
	remove: typeof removePullRequestReviewRepository;
	scan: typeof scanPullRequestReviewRepositories;
	review: typeof requestPullRequestReview;
	stop: typeof stopPullRequestReview;
	post: typeof postPullRequestReview;
	abandon: typeof abandonPullRequestReviewPost;
}

const DEFAULT_API: PullRequestReviewsApi = {
	get: getPullRequestReviews,
	connect: connectPullRequestReviewRepository,
	update: updatePullRequestReviewRepository,
	remove: removePullRequestReviewRepository,
	scan: scanPullRequestReviewRepositories,
	review: requestPullRequestReview,
	stop: stopPullRequestReview,
	post: postPullRequestReview,
	abandon: abandonPullRequestReviewPost,
};

export class PullRequestReviewsStore {
	status = $state<PullRequestReviewsStatus>('idle');
	snapshot = $state.raw<PullRequestReviewsSnapshot | null>(null);
	error = $state<string | null>(null);
	isRefreshing = $state(false);
	// Repositories with a requested scan, keyed to their scan state when it was requested.
	scanning = $state.raw<ReadonlyMap<string, string>>(new Map());
	#scanTimer: ReturnType<typeof setTimeout> | null = null;
	#refreshing: Promise<void> | null = null;
	#refreshAgain = false;
	#serverInstance: string | null = null;

	constructor(private readonly api: PullRequestReviewsApi = DEFAULT_API) {}

	confirmServerInstance(instance: string): void {
		const previous = this.#serverInstance;
		if (instance === previous) return;
		this.#serverInstance = instance;
		const hadRefresh = this.#refreshing !== null;
		this.#refreshing = null;
		this.#refreshAgain = false;
		if (previous !== null) {
			this.snapshot = null;
			this.#clearScans();
		}
		if (hadRefresh || (previous !== null && this.status !== 'idle')) void this.refresh();
	}

	get repositories(): PullRequestReviewRepository[] {
		return this.snapshot?.repositories ?? [];
	}

	get inbox() {
		return this.snapshot?.inbox ?? [];
	}

	get recentRuns() {
		return this.snapshot?.recentRuns ?? [];
	}

	get isScanning(): boolean {
		return this.scanning.size > 0;
	}

	isScanningRepository(id: string): boolean {
		return this.scanning.has(id);
	}

	repository(id: string): PullRequestReviewRepository | null {
		return this.repositories.find((repository) => repository.id === id) ?? null;
	}

	repositoryLabel(id: string): string {
		const repository = this.repository(id);
		if (!repository) return '';
		const host = ghRepositoryIdentity(repository)?.host;
		const collision = this.repositories.some(
			(other) =>
				other.id !== id &&
				other.nameWithOwner.toLowerCase() === repository.nameWithOwner.toLowerCase() &&
				ghRepositoryIdentity(other)?.host !== host,
		);
		return collision && host ? `${repository.nameWithOwner} (${host})` : repository.nameWithOwner;
	}

	async ensureLoaded(): Promise<void> {
		if (this.snapshot || this.#refreshing) return this.#refreshing ?? undefined;
		return this.refresh();
	}

	// Coalesces overlapping requests into one more read after the current one.
	refresh(): Promise<void> {
		if (this.#refreshing) {
			this.#refreshAgain = true;
			return this.#refreshing;
		}
		const instance = this.#serverInstance;
		this.#refreshing = untrack(async () => {
			do {
				this.#refreshAgain = false;
				if (this.snapshot) this.isRefreshing = true;
				else this.status = 'loading';
				try {
					const snapshot = await this.api.get();
					if (instance !== this.#serverInstance) return;
					this.apply(snapshot);
					this.error = null;
				} catch (error) {
					if (instance !== this.#serverInstance) return;
					this.error = errorMessage(error, 'Pull request reviews could not be loaded.');
					if (!this.snapshot) this.status = 'error';
				}
			} while (this.#refreshAgain);
		}).finally(() => {
			if (instance !== this.#serverInstance) return;
			this.isRefreshing = false;
			this.#refreshing = null;
		});
		return this.#refreshing;
	}

	// Refreshes after a server change this store has not seen; an unloaded store stays unloaded.
	invalidate(revision?: number): void {
		if (this.status === 'idle') return;
		if (revision !== undefined && this.snapshot && revision <= this.snapshot.revision) return;
		void this.refresh();
	}

	apply(snapshot: PullRequestReviewsSnapshot): void {
		if (this.snapshot && snapshot.revision < this.snapshot.revision) return;
		this.snapshot = snapshot;
		this.status = 'ready';
		this.#settleScans();
	}

	async #applyReply(request: () => Promise<PullRequestReviewsSnapshot>): Promise<void> {
		const instance = this.#serverInstance;
		const snapshot = await request();
		if (instance === this.#serverInstance) this.apply(snapshot);
	}

	async connect(input: PullRequestReviewRepositoryInput): Promise<void> {
		await this.#applyReply(() => this.api.connect(input));
	}

	async update(id: string, input: PullRequestReviewRepositoryInput): Promise<void> {
		await this.#applyReply(() => this.api.update(id, input));
	}

	async remove(id: string): Promise<void> {
		await this.#applyReply(() => this.api.remove(id));
	}

	// The server scans in the background; a repository stays pending until its scan state changes.
	async scan(repositoryId?: string): Promise<void> {
		const requested = repositoryId
			? this.repositories.filter((repository) => repository.id === repositoryId)
			: this.repositories;
		const scanning = new Map(this.scanning);
		for (const repository of requested)
			scanning.set(repository.id, JSON.stringify(repository.scan));
		this.scanning = scanning;
		if (this.#scanTimer) clearTimeout(this.#scanTimer);
		this.#scanTimer = setTimeout(() => this.#clearScans(), SCAN_FEEDBACK_TIMEOUT_MS);
		const instance = this.#serverInstance;
		try {
			await this.api.scan(repositoryId);
		} catch (error) {
			if (instance === this.#serverInstance) this.#clearScans();
			throw error;
		}
	}

	#settleScans(): void {
		if (this.scanning.size === 0) return;
		const pending = new Map(
			[...this.scanning].filter(([id, scan]) => {
				const repository = this.repository(id);
				return repository !== null && JSON.stringify(repository.scan) === scan;
			}),
		);
		if (pending.size === this.scanning.size) return;
		if (pending.size === 0) this.#clearScans();
		else this.scanning = pending;
	}

	#clearScans(): void {
		if (this.#scanTimer) clearTimeout(this.#scanTimer);
		this.#scanTimer = null;
		this.scanning = new Map();
	}

	async review(repositoryId: string, number: number): Promise<void> {
		await this.#applyReply(() => this.api.review(repositoryId, number));
	}

	async stop(runId: string): Promise<void> {
		await this.#applyReply(() => this.api.stop(runId));
	}

	async post(runId: string): Promise<void> {
		await this.#applyReply(() => this.api.post(runId));
	}

	async abandon(runId: string): Promise<void> {
		await this.#applyReply(() => this.api.abandon(runId));
	}
}
