import { WORKFLOW_SEMANTICS } from '$shared/workflow-types';
import type {
	WorkflowBundleResponse,
	WorkflowDefinition,
	WorkflowDefinitionResponse,
	WorkflowValidateResponse,
} from '$shared/workflow-types';
import { describe, expect, it, vi } from 'vitest';
import type { WorkflowDefinitionApi } from '../definitions/workflow-definition-browser.svelte.js';
import { WorkflowSaveHeads } from '../triggers/workflow-save-heads.svelte.js';

function head(
	definitionId: string,
	revision: number,
	digest = `sha256:${definitionId}-${revision}`,
): WorkflowDefinition {
	return { definitionId, name: `Synthetic ${definitionId}`, revision, bundleDigest: digest };
}

function detail(definitionId: string, revision: number): WorkflowDefinitionResponse {
	const definition = head(definitionId, revision);
	return { definition, revisions: [definition] };
}

async function settle(): Promise<void> {
	await Promise.resolve();
	await Promise.resolve();
}

function api(overrides: Partial<WorkflowDefinitionApi> = {}): WorkflowDefinitionApi {
	return {
		list: async () => ({ definitions: [] }),
		detail: async (definitionId) => detail(definitionId, 1),
		bundle: async (digest): Promise<WorkflowBundleResponse> => ({
			bundleDigest: digest,
			bundle: {
				semanticsVersion: WORKFLOW_SEMANTICS,
				entry: 'main.py',
				files: { 'main.py': '' },
			},
		}),
		validate: async (): Promise<WorkflowValidateResponse> => ({
			draftRevision: 0,
			bundleDigest: 'sha256:any',
			diagnostics: [],
		}),
		...overrides,
	};
}

describe('workflow save heads', () => {
	it('reuses primed heads without fetching and compares exact revisions', () => {
		const detailSpy = vi.fn<WorkflowDefinitionApi['detail']>(async (id) => detail(id, 3));
		const heads = new WorkflowSaveHeads(api({ detail: detailSpy }));
		heads.prime([head('a', 3, 'sha256:same'), head('b', 1)]);
		expect(heads.get('a')).toEqual(head('a', 3, 'sha256:same'));
		expect(heads.status('a', 3)).toBe('current');
		expect(heads.status('a', 2)).toBe('earlier');
		expect(heads.status('a', 4)).toBe('unavailable');
		expect(heads.status('c', 1)).toBe('checking');
		heads.prime([head('a', 2)]);
		expect(heads.get('a')?.revision).toBe(3);
		const stop = heads.observe('a');
		expect(detailSpy).not.toHaveBeenCalled();
		expect(heads.status('a', 2)).toBe('earlier');
		stop();
	});

	it('coalesces observers into one load and starts a post-call read for a refresh', async () => {
		const replies: PromiseWithResolvers<WorkflowDefinitionResponse>[] = [];
		const detailSpy = vi.fn<WorkflowDefinitionApi['detail']>(() => {
			const reply = Promise.withResolvers<WorkflowDefinitionResponse>();
			replies.push(reply);
			return reply.promise;
		});
		const heads = new WorkflowSaveHeads(api({ detail: detailSpy }));
		const stopFirst = heads.observe('a');
		const stopSecond = heads.observe('a');
		expect(detailSpy).toHaveBeenCalledTimes(1);
		const refresh = heads.refresh('a');
		expect(detailSpy).toHaveBeenCalledTimes(1);
		expect(heads.status('a', 2)).toBe('checking');
		expect(heads.get('a')).toBeNull();
		replies[0].resolve(detail('a', 1));
		await settle();
		expect(detailSpy).toHaveBeenCalledTimes(2);
		expect(heads.status('a', 1)).toBe('checking');
		expect(heads.status('a', 2)).toBe('checking');
		expect(heads.get('a')).toBeNull();
		replies[1].resolve(detail('a', 2));
		await expect(refresh).resolves.toEqual(head('a', 2));
		expect(heads.status('a', 2)).toBe('current');
		expect(heads.status('a', 1)).toBe('earlier');
		expect(heads.get('a')).toEqual(head('a', 2));
		stopFirst();
		stopSecond();
	});

	it('bounds concurrent lookups and starts queued definitions as slots free', async () => {
		const replies = new Map<string, PromiseWithResolvers<WorkflowDefinitionResponse>>();
		const detailSpy = vi.fn<WorkflowDefinitionApi['detail']>((id) => {
			const reply = Promise.withResolvers<WorkflowDefinitionResponse>();
			replies.set(id, reply);
			return reply.promise;
		});
		const heads = new WorkflowSaveHeads(api({ detail: detailSpy }));
		const stops = ['a', 'b', 'c', 'd'].map((id) => heads.observe(id));
		expect(detailSpy.mock.calls.map(([id]) => id)).toEqual(['a', 'b']);
		replies.get('a')?.resolve(detail('a', 1));
		await settle();
		expect(detailSpy.mock.calls.map(([id]) => id)).toEqual(['a', 'b', 'c']);
		replies.get('b')?.resolve(detail('b', 1));
		await settle();
		expect(detailSpy.mock.calls.map(([id]) => id)).toEqual(['a', 'b', 'c', 'd']);
		replies.get('c')?.resolve(detail('c', 1));
		replies.get('d')?.resolve(detail('d', 1));
		await settle();
		for (const id of ['a', 'b', 'c', 'd']) {
			expect(heads.status(id, 1)).toBe('current');
		}
		for (const stop of stops) stop();
	});

	it('aborts active and cancels queued lookups when observers leave', async () => {
		const replies: PromiseWithResolvers<WorkflowDefinitionResponse>[] = [];
		const signals: AbortSignal[] = [];
		const detailSpy = vi.fn<WorkflowDefinitionApi['detail']>((_id, _cursor, signal) => {
			signals.push(signal);
			const reply = Promise.withResolvers<WorkflowDefinitionResponse>();
			replies.push(reply);
			return reply.promise;
		});
		const heads = new WorkflowSaveHeads(api({ detail: detailSpy }));
		const stopA = heads.observe('a');
		const stopB = heads.observe('b');
		const stopC = heads.observe('c');
		expect(detailSpy).toHaveBeenCalledTimes(2);
		stopA();
		expect(signals[0].aborted).toBe(true);
		expect(heads.status('a', 1)).toBe('checking');
		stopC();
		replies[0].reject(new Error('aborted'));
		await settle();
		expect(detailSpy).toHaveBeenCalledTimes(2);
		replies[1].resolve(detail('b', 1));
		await settle();
		expect(detailSpy).toHaveBeenCalledTimes(2);
		expect(heads.status('b', 1)).toBe('current');
		stopB();
		const stopAgain = heads.observe('a');
		expect(detailSpy).toHaveBeenCalledTimes(3);
		replies[2].resolve(detail('a', 1));
		await settle();
		expect(heads.status('a', 1)).toBe('current');
		stopAgain();
	});

	it('prunes observers and reuses the cached head on later observation', async () => {
		const detailSpy = vi.fn<WorkflowDefinitionApi['detail']>(async (id) => detail(id, 1));
		const heads = new WorkflowSaveHeads(api({ detail: detailSpy }));
		const stop = heads.observe('a');
		await settle();
		expect(detailSpy).toHaveBeenCalledTimes(1);
		stop();
		stop();
		const again = heads.observe('a');
		expect(detailSpy).toHaveBeenCalledTimes(1);
		expect(heads.status('a', 1)).toBe('current');
		again();
	});

	it('revalidates a primed head and exposes checking while the refresh is pending', async () => {
		const reply = Promise.withResolvers<WorkflowDefinitionResponse>();
		const detailSpy = vi.fn<WorkflowDefinitionApi['detail']>(() => reply.promise);
		const heads = new WorkflowSaveHeads(api({ detail: detailSpy }));
		heads.prime([head('a', 1)]);
		const pending = heads.refresh('a');
		expect(heads.status('a', 1)).toBe('checking');
		expect(heads.get('a')).toBeNull();
		heads.prime([head('a', 1)]);
		expect(heads.status('a', 1)).toBe('checking');
		expect(heads.get('a')).toBeNull();
		reply.resolve(detail('a', 2));
		await expect(pending).resolves.toEqual(head('a', 2));
		expect(heads.status('a', 1)).toBe('earlier');
		expect(heads.status('a', 2)).toBe('current');
		expect(detailSpy).toHaveBeenCalledWith('a', undefined, expect.any(AbortSignal));
	});

	it('reports unavailable when a lookup fails and never keeps a stale head current', async () => {
		const heads = new WorkflowSaveHeads(
			api({
				detail: async () => {
					throw new Error('deleted');
				},
			}),
		);
		heads.prime([head('a', 2)]);
		expect(heads.status('a', 2)).toBe('current');
		await expect(heads.refresh('a')).resolves.toBeNull();
		expect(heads.status('a', 2)).toBe('unavailable');
		expect(heads.reviewStatus('a', 2)).toBe('unavailable');
		expect(heads.get('a')).toBeNull();
		const detailSpy = vi.fn<WorkflowDefinitionApi['detail']>(async () => {
			throw new Error('forbidden');
		});
		const failing = new WorkflowSaveHeads(api({ detail: detailSpy }));
		const stop = failing.observe('a');
		await settle();
		expect(failing.status('a', 1)).toBe('unavailable');
		expect(failing.get('a')).toBeNull();
		const second = failing.observe('a');
		expect(detailSpy).toHaveBeenCalledTimes(1);
		stop();
		second();
	});

	it('rejects a detail response for another definition', async () => {
		const heads = new WorkflowSaveHeads(
			api({ detail: async () => ({ definition: head('b', 1), revisions: [] }) }),
		);
		await expect(heads.refresh('a')).resolves.toBeNull();
		expect(heads.status('a', 1)).toBe('unavailable');
		expect(heads.get('a')).toBeNull();
	});

	it('reuses a primed head that overlaps an active load and cancels a queued load', async () => {
		const replies = new Map<string, PromiseWithResolvers<WorkflowDefinitionResponse>>();
		const detailSpy = vi.fn<WorkflowDefinitionApi['detail']>((id) => {
			const reply = Promise.withResolvers<WorkflowDefinitionResponse>();
			replies.set(id, reply);
			return reply.promise;
		});
		const heads = new WorkflowSaveHeads(api({ detail: detailSpy }));
		const stopA = heads.observe('a');
		const stopB = heads.observe('b');
		const stopC = heads.observe('c');
		heads.prime([head('a', 2), head('c', 4)]);
		expect(heads.status('a', 2)).toBe('current');
		expect(heads.get('a')).toEqual(head('a', 2));
		expect(heads.status('c', 4)).toBe('current');
		expect(detailSpy).toHaveBeenCalledTimes(2);
		replies.get('a')?.reject(new Error('late failure'));
		replies.get('b')?.resolve(detail('b', 1));
		await settle();
		expect(heads.status('a', 2)).toBe('current');
		expect(heads.status('b', 1)).toBe('current');
		expect(detailSpy).toHaveBeenCalledTimes(2);
		stopA();
		stopB();
		stopC();
	});

	it('clears owner heads on invalidation, aborts stale lookups and resubscribes observers', async () => {
		const replies: PromiseWithResolvers<WorkflowDefinitionResponse>[] = [];
		const signals: AbortSignal[] = [];
		const detailSpy = vi.fn<WorkflowDefinitionApi['detail']>((id, _cursor, signal) => {
			signals.push(signal);
			const reply = Promise.withResolvers<WorkflowDefinitionResponse>();
			replies.push(reply);
			return reply.promise;
		});
		const heads = new WorkflowSaveHeads(api({ detail: detailSpy }));
		heads.prime([head('a', 1)]);
		const stopA = heads.observe('a');
		const stopB = heads.observe('b');
		expect(detailSpy).toHaveBeenCalledTimes(1);
		expect(heads.status('a', 1)).toBe('current');
		heads.invalidate();
		expect(signals[0].aborted).toBe(true);
		expect(heads.get('a')).toBeNull();
		expect(heads.status('a', 1)).toBe('checking');
		expect(heads.status('b', 1)).toBe('checking');
		expect(detailSpy).toHaveBeenCalledTimes(3);
		replies[0].resolve(detail('b', 9));
		replies[1].resolve(detail('a', 2));
		replies[2].resolve(detail('b', 3));
		await settle();
		expect(heads.status('a', 2)).toBe('current');
		expect(heads.status('a', 1)).toBe('earlier');
		expect(heads.status('b', 3)).toBe('current');
		expect(heads.get('b')?.revision).toBe(3);
		stopA();
		stopB();
	});

	it('resolves pending refreshes with null when invalidated', async () => {
		const reply = Promise.withResolvers<WorkflowDefinitionResponse>();
		const signals: AbortSignal[] = [];
		const detailSpy = vi.fn<WorkflowDefinitionApi['detail']>((_id, _cursor, signal) => {
			signals.push(signal);
			return reply.promise;
		});
		const heads = new WorkflowSaveHeads(api({ detail: detailSpy }));
		const pending = heads.refresh('a');
		const trailing = heads.refresh('a');
		heads.invalidate();
		expect(signals[0].aborted).toBe(true);
		await expect(pending).resolves.toBeNull();
		await expect(trailing).resolves.toBeNull();
		reply.resolve(detail('a', 1));
		await settle();
		expect(heads.status('a', 1)).toBe('checking');
		expect(heads.get('a')).toBeNull();
		expect(detailSpy).toHaveBeenCalledTimes(1);
	});

	it('marks cached current heads unverified without fetching and keeps earlier heads reviewable', async () => {
		const detailSpy = vi.fn<WorkflowDefinitionApi['detail']>(async (id) => detail(id, 2));
		const heads = new WorkflowSaveHeads(api({ detail: detailSpy }));
		heads.prime([head('a', 2), head('b', 1)]);
		expect(heads.status('a', 2)).toBe('current');
		expect(heads.status('a', 1)).toBe('earlier');
		expect(heads.status('b', 1)).toBe('current');
		expect(heads.reviewStatus('a', 2)).toBe('current');

		heads.markStale();
		heads.markStale();
		expect(detailSpy).not.toHaveBeenCalled();
		expect(heads.get('a')).toEqual(head('a', 2));
		expect(heads.reviewStatus('a', 2)).toBe('stale');
		expect(heads.reviewStatus('b', 1)).toBe('stale');
		expect(heads.reviewStatus('a', 1)).toBe('earlier');
		expect(heads.status('a', 2)).toBe('unavailable');
		expect(heads.status('a', 1)).toBe('earlier');
		expect(heads.status('b', 1)).toBe('unavailable');

		heads.prime([head('a', 2)]);
		expect(heads.status('a', 2)).toBe('current');
		expect(heads.reviewStatus('a', 2)).toBe('current');
		expect(detailSpy).not.toHaveBeenCalled();

		heads.markStale();
		await expect(heads.refresh('a')).resolves.toEqual(head('a', 2));
		expect(detailSpy).toHaveBeenCalledTimes(1);
		expect(heads.status('a', 2)).toBe('current');
		expect(heads.reviewStatus('a', 2)).toBe('current');
		expect(heads.status('b', 1)).toBe('unavailable');
		expect(heads.reviewStatus('b', 1)).toBe('stale');
	});

	it('refetches a stale cached head once when it becomes newly observed', async () => {
		const detailSpy = vi.fn<WorkflowDefinitionApi['detail']>(async (id) => detail(id, 3));
		const heads = new WorkflowSaveHeads(api({ detail: detailSpy }));
		heads.prime([head('a', 2)]);
		heads.markStale();
		expect(heads.status('a', 2)).toBe('unavailable');
		expect(detailSpy).not.toHaveBeenCalled();

		const stopFirst = heads.observe('a');
		const stopSecond = heads.observe('a');
		expect(detailSpy).toHaveBeenCalledTimes(1);
		expect(heads.status('a', 2)).toBe('checking');
		await settle();
		await settle();
		expect(heads.status('a', 3)).toBe('current');
		expect(heads.status('a', 2)).toBe('earlier');
		stopFirst();
		stopSecond();
	});

	it('does not abort in-flight lookups or restart them when marked stale', async () => {
		const replies: PromiseWithResolvers<WorkflowDefinitionResponse>[] = [];
		const signals: AbortSignal[] = [];
		const detailSpy = vi.fn<WorkflowDefinitionApi['detail']>((id, _cursor, signal) => {
			signals.push(signal);
			const reply = Promise.withResolvers<WorkflowDefinitionResponse>();
			replies.push(reply);
			return reply.promise;
		});
		const heads = new WorkflowSaveHeads(api({ detail: detailSpy }));
		const stop = heads.observe('a');
		expect(detailSpy).toHaveBeenCalledTimes(1);
		heads.markStale();
		heads.markStale();
		expect(signals[0].aborted).toBe(false);
		expect(detailSpy).toHaveBeenCalledTimes(1);
		replies[0].resolve(detail('a', 2));
		await settle();
		expect(heads.reviewStatus('a', 2)).toBe('stale');
		expect(heads.status('a', 2)).toBe('unavailable');
		expect(heads.status('a', 1)).toBe('earlier');
		expect(detailSpy).toHaveBeenCalledTimes(1);

		heads.prime([head('b', 1)]);
		const pending = heads.refresh('b');
		expect(detailSpy).toHaveBeenCalledTimes(2);
		heads.markStale();
		heads.markStale();
		expect(signals[1].aborted).toBe(false);
		replies[1].resolve(detail('b', 2));
		await expect(pending).resolves.toEqual(head('b', 2));
		expect(heads.reviewStatus('b', 2)).toBe('stale');
		expect(heads.status('b', 1)).toBe('earlier');
		expect(detailSpy).toHaveBeenCalledTimes(2);
		const recheck = heads.refresh('b');
		replies[2].resolve(detail('b', 3));
		await expect(recheck).resolves.toEqual(head('b', 3));
		expect(heads.status('b', 2)).toBe('earlier');
		expect(heads.status('b', 3)).toBe('current');
		expect(heads.reviewStatus('a', 2)).toBe('stale');
		expect(detailSpy).toHaveBeenCalledTimes(3);
		stop();
	});

	it.each(['load', 'refresh'])(
		'keeps a fresh prime after an invalidated %s resolves',
		async (kind) => {
			const pending = Promise.withResolvers<WorkflowDefinitionResponse>();
			const heads = new WorkflowSaveHeads(api({ detail: () => pending.promise }));
			if (kind === 'load') heads.observe('a');
			else void heads.refresh('a');
			const delayed = heads.captureCatalogPrime();
			heads.markStale();
			heads.captureCatalogPrime()([head('a', 3)]);
			pending.resolve(detail('a', 2));
			await settle();
			expect(heads.reviewStatus('a', 3)).toBe('current');
			delayed([head('a', 2), head('b', 3)]);
			expect(heads.reviewStatus('a', 3)).toBe('current');
			expect(heads.reviewStatus('b', 3)).toBe('stale');
			expect(heads.reviewStatus('b', 2)).toBe('earlier');
			heads.dispose();
		},
	);

	it('isolates invalidations by owner and verifies equality on a trailing refresh', async () => {
		const pending = Promise.withResolvers<WorkflowDefinitionResponse>();
		const detailSpy = vi
			.fn<WorkflowDefinitionApi['detail']>(async (id) => detail(id, 2))
			.mockReturnValueOnce(pending.promise);
		const owner = new WorkflowSaveHeads(api({ detail: detailSpy }));
		const other = new WorkflowSaveHeads(api({ detail: detailSpy }));
		const first = owner.refresh('a');
		const independent = other.refresh('a');
		owner.markStale();
		const recheck = owner.refresh('a');
		owner.markStale();
		await independent;
		expect(other.status('a', 2)).toBe('current');
		pending.resolve(detail('a', 2));
		await first;
		await recheck;
		expect(owner.status('a', 2)).toBe('current');
		expect(detailSpy).toHaveBeenCalledTimes(3);
	});

	it('refetches stale observed heads on subsequent invalidation', async () => {
		const detailSpy = vi.fn<WorkflowDefinitionApi['detail']>(async (id) => detail(id, 2));
		const heads = new WorkflowSaveHeads(api({ detail: detailSpy }));
		heads.prime([head('a', 1)]);
		const stop = heads.observe('a');
		expect(detailSpy).not.toHaveBeenCalled();
		heads.markStale();
		expect(heads.status('a', 1)).toBe('unavailable');
		expect(detailSpy).not.toHaveBeenCalled();
		heads.invalidate();
		expect(detailSpy).toHaveBeenCalledTimes(1);
		expect(heads.status('a', 1)).toBe('checking');
		await settle();
		expect(heads.status('a', 2)).toBe('current');
		stop();
	});

	it('aborts lookups on dispose and ignores later calls', async () => {
		const reply = Promise.withResolvers<WorkflowDefinitionResponse>();
		const signals: AbortSignal[] = [];
		const detailSpy = vi.fn<WorkflowDefinitionApi['detail']>((_id, _cursor, signal) => {
			signals.push(signal);
			return reply.promise;
		});
		const heads = new WorkflowSaveHeads(api({ detail: detailSpy }));
		const pending = heads.refresh('a');
		heads.prime([head('a', 1)]);
		heads.dispose();
		expect(signals[0].aborted).toBe(true);
		await expect(pending).resolves.toBeNull();
		reply.resolve(detail('a', 1));
		await settle();
		expect(heads.status('a', 1)).toBe('unavailable');
		expect(heads.get('a')).toBeNull();
		heads.prime([head('a', 2)]);
		expect(heads.status('a', 2)).toBe('unavailable');
		const stop = heads.observe('a');
		stop();
		await expect(heads.refresh('a')).resolves.toBeNull();
		heads.invalidate();
		expect(detailSpy).toHaveBeenCalledTimes(1);
	});

	it('coalesces concurrent refreshes into one trailing read and reads again for later refreshes', async () => {
		const replies: PromiseWithResolvers<WorkflowDefinitionResponse>[] = [];
		const detailSpy = vi.fn<WorkflowDefinitionApi['detail']>(() => {
			const reply = Promise.withResolvers<WorkflowDefinitionResponse>();
			replies.push(reply);
			return reply.promise;
		});
		const heads = new WorkflowSaveHeads(api({ detail: detailSpy }));
		heads.prime([head('a', 1)]);
		const first = heads.refresh('a');
		const second = heads.refresh('a');
		const third = heads.refresh('a');
		expect(second).not.toBe(first);
		expect(third).toBe(second);
		expect(detailSpy).toHaveBeenCalledTimes(1);
		expect(heads.status('a', 1)).toBe('checking');
		expect(heads.get('a')).toBeNull();
		replies[0].resolve(detail('a', 1));
		await expect(first).resolves.toEqual(head('a', 1));
		await settle();
		expect(detailSpy).toHaveBeenCalledTimes(2);
		expect(heads.status('a', 1)).toBe('checking');
		expect(heads.get('a')).toBeNull();
		const fourth = heads.refresh('a');
		expect(fourth).not.toBe(second);
		expect(detailSpy).toHaveBeenCalledTimes(2);
		replies[1].resolve(detail('a', 2));
		await expect(second).resolves.toEqual(head('a', 2));
		await settle();
		expect(detailSpy).toHaveBeenCalledTimes(3);
		expect(heads.status('a', 2)).toBe('checking');
		replies[2].resolve(detail('a', 3));
		await expect(fourth).resolves.toEqual(head('a', 3));
		expect(heads.status('a', 3)).toBe('current');
		expect(heads.status('a', 2)).toBe('earlier');
		expect(heads.get('a')).toEqual(head('a', 3));
	});

	it('keeps a higher revision prime during a pending refresh and hides it until success', async () => {
		const reply = Promise.withResolvers<WorkflowDefinitionResponse>();
		const detailSpy = vi.fn<WorkflowDefinitionApi['detail']>(() => reply.promise);
		const heads = new WorkflowSaveHeads(api({ detail: detailSpy }));
		heads.prime([head('a', 2)]);
		const pending = heads.refresh('a');
		expect(detailSpy).toHaveBeenCalledTimes(1);
		heads.prime([head('a', 4)]);
		expect(heads.status('a', 4)).toBe('checking');
		expect(heads.get('a')).toBeNull();
		reply.resolve(detail('a', 3));
		await expect(pending).resolves.toEqual(head('a', 4));
		expect(heads.status('a', 4)).toBe('current');
		expect(heads.status('a', 3)).toBe('earlier');
		expect(heads.get('a')).toEqual(head('a', 4));
		heads.prime([head('a', 2)]);
		expect(heads.status('a', 4)).toBe('current');
		expect(heads.get('a')).toEqual(head('a', 4));
	});

	it('reports unavailable when an active refresh fails after a confirmed prime', async () => {
		const reply = Promise.withResolvers<WorkflowDefinitionResponse>();
		const detailSpy = vi.fn<WorkflowDefinitionApi['detail']>(() => reply.promise);
		const heads = new WorkflowSaveHeads(api({ detail: detailSpy }));
		heads.prime([head('a', 1)]);
		const pending = heads.refresh('a');
		heads.prime([head('a', 2)]);
		expect(heads.status('a', 2)).toBe('checking');
		expect(heads.get('a')).toBeNull();
		reply.reject(new Error('offline'));
		await expect(pending).resolves.toBeNull();
		expect(heads.status('a', 2)).toBe('unavailable');
		expect(heads.get('a')).toBeNull();
	});

	it('ignores a late pre-save load result for a refresh confirmed after the save', async () => {
		const replies: PromiseWithResolvers<WorkflowDefinitionResponse>[] = [];
		const detailSpy = vi.fn<WorkflowDefinitionApi['detail']>(() => {
			const reply = Promise.withResolvers<WorkflowDefinitionResponse>();
			replies.push(reply);
			return reply.promise;
		});
		const heads = new WorkflowSaveHeads(api({ detail: detailSpy }));
		const stop = heads.observe('a');
		heads.prime([head('a', 2)]);
		expect(heads.status('a', 2)).toBe('current');
		const refresh = heads.refresh('a');
		expect(detailSpy).toHaveBeenCalledTimes(1);
		expect(heads.status('a', 2)).toBe('checking');
		replies[0].resolve(detail('a', 1));
		await settle();
		expect(detailSpy).toHaveBeenCalledTimes(2);
		expect(heads.status('a', 2)).toBe('checking');
		expect(heads.get('a')).toBeNull();
		replies[1].resolve(detail('a', 2));
		await expect(refresh).resolves.toEqual(head('a', 2));
		expect(heads.status('a', 2)).toBe('current');
		expect(heads.get('a')).toEqual(head('a', 2));
		stop();
	});

	it('keeps a pre-review refresh from satisfying a later refresh call', async () => {
		const replies: PromiseWithResolvers<WorkflowDefinitionResponse>[] = [];
		const detailSpy = vi.fn<WorkflowDefinitionApi['detail']>(() => {
			const reply = Promise.withResolvers<WorkflowDefinitionResponse>();
			replies.push(reply);
			return reply.promise;
		});
		const heads = new WorkflowSaveHeads(api({ detail: detailSpy }));
		heads.prime([head('a', 1)]);
		const preReview = heads.refresh('a');
		const postReview = heads.refresh('a');
		expect(preReview).not.toBe(postReview);
		expect(detailSpy).toHaveBeenCalledTimes(1);
		replies[0].resolve(detail('a', 2));
		await expect(preReview).resolves.toEqual(head('a', 2));
		await settle();
		expect(detailSpy).toHaveBeenCalledTimes(2);
		expect(heads.status('a', 2)).toBe('checking');
		replies[1].resolve(detail('a', 3));
		await expect(postReview).resolves.toEqual(head('a', 3));
		expect(heads.status('a', 3)).toBe('current');
		expect(heads.status('a', 2)).toBe('earlier');
	});

	it('keeps trailing refreshes within the lookup concurrency bound', async () => {
		const pending: { id: string; reply: PromiseWithResolvers<WorkflowDefinitionResponse> }[] = [];
		const detailSpy = vi.fn<WorkflowDefinitionApi['detail']>((id) => {
			const reply = Promise.withResolvers<WorkflowDefinitionResponse>();
			pending.push({ id, reply });
			return reply.promise;
		});
		const heads = new WorkflowSaveHeads(api({ detail: detailSpy }));
		const stopA = heads.observe('a');
		const stopB = heads.observe('b');
		expect(pending.map(({ id }) => id)).toEqual(['a', 'b']);
		const refreshA = heads.refresh('a');
		expect(pending).toHaveLength(2);
		pending[0].reply.resolve(detail('a', 1));
		await settle();
		expect(pending.map(({ id }) => id)).toEqual(['a', 'b', 'a']);
		const refreshB = heads.refresh('b');
		expect(pending).toHaveLength(3);
		pending[1].reply.resolve(detail('b', 1));
		await settle();
		expect(pending.map(({ id }) => id)).toEqual(['a', 'b', 'a', 'b']);
		pending[2].reply.resolve(detail('a', 2));
		pending[3].reply.resolve(detail('b', 2));
		await expect(refreshA).resolves.toEqual(head('a', 2));
		await expect(refreshB).resolves.toEqual(head('b', 2));
		expect(heads.status('a', 2)).toBe('current');
		expect(heads.status('b', 2)).toBe('current');
		stopA();
		stopB();
	});

	it('upgrades a queued load to refresh without an extra read', async () => {
		const replies: PromiseWithResolvers<WorkflowDefinitionResponse>[] = [];
		const detailSpy = vi.fn<WorkflowDefinitionApi['detail']>(() => {
			const reply = Promise.withResolvers<WorkflowDefinitionResponse>();
			replies.push(reply);
			return reply.promise;
		});
		const heads = new WorkflowSaveHeads(api({ detail: detailSpy }));
		const stopA = heads.observe('a');
		const stopB = heads.observe('b');
		const stopC = heads.observe('c');
		const refresh = heads.refresh('c');
		expect(detailSpy).toHaveBeenCalledTimes(2);
		replies[0].resolve(detail('a', 1));
		await settle();
		expect(detailSpy).toHaveBeenCalledTimes(3);
		expect(heads.status('c', 1)).toBe('checking');
		replies[2].resolve(detail('c', 2));
		await expect(refresh).resolves.toEqual(head('c', 2));
		expect(heads.status('c', 2)).toBe('current');
		replies[1].resolve(detail('b', 1));
		await settle();
		stopA();
		stopB();
		stopC();
	});

	it('runs a trailing refresh after the last observer leaves an active load', async () => {
		const replies: PromiseWithResolvers<WorkflowDefinitionResponse>[] = [];
		const signals: AbortSignal[] = [];
		const detailSpy = vi.fn<WorkflowDefinitionApi['detail']>((_id, _cursor, signal) => {
			signals.push(signal);
			const reply = Promise.withResolvers<WorkflowDefinitionResponse>();
			replies.push(reply);
			return reply.promise;
		});
		const heads = new WorkflowSaveHeads(api({ detail: detailSpy }));
		const stop = heads.observe('a');
		const refresh = heads.refresh('a');
		expect(detailSpy).toHaveBeenCalledTimes(1);
		stop();
		expect(signals[0].aborted).toBe(true);
		expect(detailSpy).toHaveBeenCalledTimes(2);
		expect(heads.status('a', 1)).toBe('checking');
		replies[0].reject(new Error('aborted'));
		await settle();
		replies[1].resolve(detail('a', 2));
		await expect(refresh).resolves.toEqual(head('a', 2));
		expect(heads.status('a', 2)).toBe('current');
		expect(heads.get('a')).toEqual(head('a', 2));
	});

	it('resolves active and trailing refreshes on dispose during refresh', async () => {
		const reply = Promise.withResolvers<WorkflowDefinitionResponse>();
		const signals: AbortSignal[] = [];
		const detailSpy = vi.fn<WorkflowDefinitionApi['detail']>((_id, _cursor, signal) => {
			signals.push(signal);
			return reply.promise;
		});
		const heads = new WorkflowSaveHeads(api({ detail: detailSpy }));
		heads.prime([head('a', 1)]);
		const active = heads.refresh('a');
		const trailing = heads.refresh('a');
		expect(active).not.toBe(trailing);
		heads.dispose();
		expect(signals[0].aborted).toBe(true);
		await expect(active).resolves.toBeNull();
		await expect(trailing).resolves.toBeNull();
		reply.resolve(detail('a', 2));
		await settle();
		expect(detailSpy).toHaveBeenCalledTimes(1);
		expect(heads.status('a', 2)).toBe('unavailable');
		expect(heads.get('a')).toBeNull();
	});
});
