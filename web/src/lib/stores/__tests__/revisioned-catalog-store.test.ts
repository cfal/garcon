import { describe, expect, it, vi } from 'vitest';
import { ApiError } from '$lib/api/client.js';
import { PreamblesStore, type PreamblesStoreDeps } from '$lib/preambles/preambles-store.svelte.js';
import { SnippetsStore, type SnippetsStoreDeps } from '$lib/snippets/snippets-store.svelte.js';
import { PREAMBLE_ERROR_CODES } from '$shared/preambles';
import { SNIPPET_ERROR_CODES } from '$shared/snippets';

type ReadRevision = () => Promise<number>;
type FailedRemove = () => Promise<never>;

describe.each([
	{
		name: 'preambles',
		codes: PREAMBLE_ERROR_CODES,
		make: (read: ReadRevision, remove?: FailedRemove) =>
			new PreamblesStore({
				get: async () => ({ revision: await read(), preambles: [] }),
				remove,
			} satisfies PreamblesStoreDeps),
	},
	{
		name: 'snippets',
		codes: SNIPPET_ERROR_CODES,
		make: (read: ReadRevision, remove?: FailedRemove) =>
			new SnippetsStore({
				get: async () => ({ revision: await read(), snippets: [] }),
				remove,
			} satisfies SnippetsStoreDeps),
	},
])('$name catalog', ({ name, codes, make }) => {
	it('does not load an idle catalog on invalidation', async () => {
		const read = vi.fn<ReadRevision>().mockResolvedValue(1);
		const store = make(read);
		await store.refreshIfLoaded();
		expect(read).not.toHaveBeenCalled();
		expect(store.status).toBe('idle');
		expect(store.snapshot).toBeNull();
	});

	it('shares concurrent reads and runs a queued invalidation afterwards', async () => {
		const first = Promise.withResolvers<number>();
		const read = vi.fn<ReadRevision>().mockReturnValueOnce(first.promise).mockResolvedValue(2);
		const store = make(read);
		const loads = Promise.all([store.ensureLoaded(), store.ensureLoaded()]);
		const queued = store.refreshIfLoaded();
		expect(store.status).toBe('loading');
		expect(read).toHaveBeenCalledOnce();
		first.resolve(1);
		expect((await loads).map((value) => value.revision)).toEqual([1, 1]);
		await queued;
		expect(read).toHaveBeenCalledTimes(2);
		expect(store.snapshot?.revision).toBe(2);
	});

	it('rejects stale revisions and retains data on a failed refresh', async () => {
		const read = vi.fn<ReadRevision>()
			.mockResolvedValueOnce(3)
			.mockResolvedValueOnce(2)
			.mockRejectedValueOnce(new Error('offline'));
		const store = make(read);
		const original = await store.ensureLoaded();
		await expect(store.refresh()).resolves.toEqual(original);
		const refreshing = store.refreshInBackground();
		expect(store.isRefreshing).toBe(true);
		await refreshing;
		expect(store.isRefreshing).toBe(false);
		expect(store.snapshot).toEqual(original);
		expect(store.error).toBe('offline');
		expect(store.status).toBe('ready');
	});

	it('allows retry after an initial failure', async () => {
		const read = vi.fn<ReadRevision>().mockRejectedValueOnce(null).mockResolvedValue(1);
		const store = make(read);
		await store.loadInBackground();
		expect(store.status).toBe('error');
		expect(store.error).toBe(`Failed to load ${name}`);
		await store.ensureLoaded();
		expect(store.status).toBe('ready');
		expect(store.error).toBeNull();
	});

	it.each([
		[409, codes.revisionConflict, 2],
		[404, codes.notFound, 2],
		[409, 'nameConflict' in codes ? codes.nameConflict : 'OTHER', 1],
	] as const)('handles %s %s while preserving the original error', async (status, code, reads) => {
		const failure = new ApiError(status, 'failed', code);
		const read = vi.fn<ReadRevision>().mockResolvedValueOnce(1).mockResolvedValue(2);
		const store = make(read, vi.fn<FailedRemove>().mockRejectedValue(failure));
		await expect(store.remove('a', 1)).rejects.toBe(failure);
		expect(read).toHaveBeenCalledTimes(reads);
		expect(store.snapshot?.revision).toBe(reads);
		expect(store.status).toBe('ready');
		if (store instanceof PreamblesStore) {
			expect(store.invalidationVersion).toBe(reads - 1);
		}
	});
});
