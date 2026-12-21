import { describe, expect, it, vi } from 'vitest';
import type { PullRequestReviewsSnapshot } from '$shared/pull-request-reviews';
import {
	PullRequestReviewsStore,
	type PullRequestReviewsApi,
} from '../pull-request-reviews-store.svelte.js';

function snapshot(revision: number): PullRequestReviewsSnapshot {
	return { revision, repositories: [], inbox: [], recentRuns: [] };
}

function fixture() {
	const api = {
		get: vi.fn<PullRequestReviewsApi['get']>(),
		connect: vi.fn<PullRequestReviewsApi['connect']>(),
		update: vi.fn<PullRequestReviewsApi['update']>(),
		remove: vi.fn<PullRequestReviewsApi['remove']>(),
		scan: vi.fn<PullRequestReviewsApi['scan']>(),
		review: vi.fn<PullRequestReviewsApi['review']>(),
		stop: vi.fn<PullRequestReviewsApi['stop']>(),
		post: vi.fn<PullRequestReviewsApi['post']>(),
		abandon: vi.fn<PullRequestReviewsApi['abandon']>(),
	} satisfies PullRequestReviewsApi;
	const store = new PullRequestReviewsStore(api);
	store.confirmServerInstance('first');
	store.apply(snapshot(12));
	return { api, store };
}

describe('review revision scope', () => {
	it('refreshes a loaded cache at a lower revision after a confirmed server change', async () => {
		const { api, store } = fixture();
		api.get.mockResolvedValueOnce(snapshot(4)).mockResolvedValueOnce(snapshot(5));
		store.confirmServerInstance('second');
		await vi.waitFor(() => expect(store.snapshot?.revision).toBe(4));
		store.invalidate(5);
		await vi.waitFor(() => expect(store.snapshot?.revision).toBe(5));
		expect(api.get).toHaveBeenCalledTimes(2);
	});

	it('keeps the same-instance fence through reconnect and accepts equal readbacks', async () => {
		const { api, store } = fixture();
		const previous = store.snapshot;
		api.get.mockResolvedValueOnce(snapshot(4));
		store.confirmServerInstance('first');
		await store.refresh();
		expect(store.snapshot).toBe(previous);
		store.invalidate(11);
		expect(api.get).toHaveBeenCalledTimes(1);
		const sameRevision = snapshot(12);
		api.get.mockResolvedValueOnce(sameRevision);
		await store.refresh();
		expect(store.snapshot).toBe(sameRevision);
	});

	it('ignores late refresh and mutation readbacks from the old server', async () => {
		const { api, store } = fixture();
		const oldRefresh = Promise.withResolvers<PullRequestReviewsSnapshot>();
		const oldMutation = Promise.withResolvers<PullRequestReviewsSnapshot>();
		api.get.mockReturnValueOnce(oldRefresh.promise).mockResolvedValueOnce(snapshot(4));
		api.stop.mockReturnValueOnce(oldMutation.promise);
		const pendingRefresh = store.refresh();
		const pendingMutation = store.stop('run-1');
		store.confirmServerInstance('second');
		await vi.waitFor(() => expect(store.snapshot?.revision).toBe(4));
		oldRefresh.resolve(snapshot(13));
		oldMutation.resolve(snapshot(14));
		await Promise.all([pendingRefresh, pendingMutation]);
		expect(store.snapshot?.revision).toBe(4);
		expect(store.isRefreshing).toBe(false);
	});
});
