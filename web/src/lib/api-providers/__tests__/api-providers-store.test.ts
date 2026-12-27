import { describe, expect, it, vi } from 'vitest';
import { ApiError } from '$lib/api/client';
import type { ProviderEditorSnapshot } from '$shared/api-providers';
import { ApiProvidersStore } from '../api-providers-store.svelte';

const snapshot = (revision = 1): ProviderEditorSnapshot => ({
	providers: [], assignments: { revision, assignments: { local: ['profile_one'] } },
});

function fixture() {
	const api = { read: vi.fn(async () => snapshot()), delete: vi.fn(async () => {}) };
	const invalidate = vi.fn();
	return { api, invalidate, store: new ApiProvidersStore(invalidate, api) };
}

describe('ApiProvidersStore', () => {
	it('coalesces reads, fences pre-mutation responses, and refreshes only retained consumers', async () => {
		const { api, invalidate, store } = fixture();
		const pending = Promise.withResolvers<ProviderEditorSnapshot>();
		api.read.mockReturnValueOnce(pending.promise).mockResolvedValue(snapshot(2));
		const release = store.retain();
		const first = store.refresh();
		expect(api.read).toHaveBeenCalledTimes(1);
		store.invalidate();
		await store.refresh();
		expect(store.snapshot?.assignments.revision).toBe(2);
		pending.resolve(snapshot(1));
		await first;
		expect(store.snapshot?.assignments.revision).toBe(2);
		expect(store.loading).toBe(false);
		release();
		store.invalidate();
		expect(api.read).toHaveBeenCalledTimes(2);
		expect(invalidate).toHaveBeenCalledTimes(2);
	});

	it('returns an independent list of persisted executors for each profile', async () => {
		const { store } = fixture();
		await store.refresh();
		const executorIds = store.executorIdsFor('profile_one');
		expect(executorIds).toEqual(['local']);
		expect(store.executorIdsFor('missing')).toEqual([]);
		executorIds.pop();
		expect(store.executorIdsFor('profile_one')).toEqual(['local']);
		expect(store.isAssigned('local', 'profile_one')).toBe(true);
	});

	it('reconciles uncertain failures while retaining the error instead of claiming success', async () => {
		const { api, invalidate, store } = fixture();
		api.delete.mockRejectedValue(new Error('Durability unknown'));
		await store.deleteProfile('profile_one', 4);
		expect(api.read).toHaveBeenCalledOnce();
		expect(invalidate).toHaveBeenCalledOnce();
		expect(store.error).toBe('Durability unknown');
		expect(store.mutating).toBe(false);
	});

	it('refuses a deletion while an earlier save is unresolved', async () => {
		const { api, store } = fixture();
		const save = Promise.withResolvers<void>();
		const saving = store.trackSave(() => save.promise);
		await store.deleteProfile('profile_one', 4);
		expect(api.delete).not.toHaveBeenCalled();

		store.reportUnknownOutcome();
		save.resolve();
		await saving;
		api.read.mockRejectedValueOnce(new Error('Unreachable'));
		await store.refresh();
		expect(store.changesPaused).toBe(true);
		await store.deleteProfile('profile_one', 4);
		expect(api.delete).not.toHaveBeenCalled();

		await store.refresh();
		expect(store.changesPaused).toBe(false);
		await store.deleteProfile('profile_one', 4);
		expect(api.delete).toHaveBeenCalledExactlyOnceWith('profile_one', 4);
	});

	it('settles only after pending changes finish and a read confirms the latest state', async () => {
		const { api, store } = fixture();
		const save = Promise.withResolvers<void>();
		const deletion = Promise.withResolvers<void>();
		api.delete.mockReturnValueOnce(deletion.promise);
		const deleting = store.deleteProfile('profile_one', 4);
		const saving = store.trackSave(() => save.promise).then(() => store.invalidate());
		let settled = false;
		const settling = store.settle().then(() => { settled = true; });
		deletion.resolve();
		await deleting;
		expect(settled).toBe(false);
		expect(store.changesPaused).toBe(true);
		api.read.mockResolvedValue(snapshot(7));
		save.resolve();
		await Promise.all([saving, settling]);
		expect(store.changesPaused).toBe(false);
		expect(store.snapshot?.assignments.revision).toBe(7);
	});

	it.each([
		['a lost reply', new TypeError('Failed to fetch'), true],
		['unavailable storage', new ApiError(503, 'Storage unavailable', 'API_PROVIDER_STORAGE_UNAVAILABLE'), true],
		['a proxy refusal', new ApiError(403, 'Forbidden'), true],
		['a definite refusal', new ApiError(409, 'Provider is in use', 'API_PROVIDER_IN_USE'), false],
	])('keeps changes paused after a deletion with %s only while its outcome is unknown', async (_case, failure, paused) => {
		const { api, store } = fixture();
		api.delete.mockRejectedValueOnce(failure);
		api.read.mockRejectedValueOnce(new Error('Unreachable'));
		await store.deleteProfile('profile_one', 4);
		expect(store.mutating).toBe(false);
		expect(store.changesPaused).toBe(paused);
		await store.refresh();
		expect(store.changesPaused).toBe(false);
	});
});
